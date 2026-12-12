//! Hub startup, loading, focus and matchday copy on the shared synthetic slate.

use std::time::{Duration, UNIX_EPOCH};

use iptv_app::{
    PremierLeagueScenario, premier_league_fixture_requests, release_premier_league_fixtures,
};
use iptv_library::inspection::SportsPreference;
use iptv_providers::SecretUrl;
use iptv_settings::{Settings, Value, keys};
use iptv_store_sqlite::GuideSource;
use nsh_core::{ApproxTextEngine, Size, TextEngine, platform::Idiom, prelude::px};

use crate::{
    Headless,
    browse_fixture::open_rail_item,
    isolated::{Home, open_database},
    personalization::{Fixture, launch_playlist, step},
    sports_playback::{DELAY, WAIT, wait_open},
    sports_ui::{has_text, wait_panel_title, wait_text},
};

const THORNWICK: &str = "Thornwick United – Calderby Rovers";
const CLUB_GAME: &str = "id:sports-team-row >> nth=0 >> id:sports-game";
const LEAGUE_TAB: &str = "id:sports-groups >> role:tab[Premier League]";

fn home(here: &str, scenario: PremierLeagueScenario) -> Option<Home> {
    crate::isolated::run_with_env(
        here,
        &[
            ("PATINA_SPORTS_HUB", "1"),
            ("PATINA_TEST_SPORTS_FIXTURES", scenario.fixture_name()),
            ("PATINA_TEST_PL_HUB_CONTROL", "1"),
            ("IPTV_TEST_USE_ENGINE_WALL_CLOCK", "1"),
            ("TZ", "UTC0"),
            ("IPTV_TEST_UTC_OFFSET_MINUTES", "0"),
        ],
    )
}

fn launch(
    home: Home,
    scenario: PremierLeagueScenario,
    follow: bool,
    consent: bool,
) -> (Fixture, crate::support::Server) {
    const DAY: i64 = 86_400;
    // Guide import records real time. Choose the next 8:20 AM so import
    // timestamps precede the controlled Sports query even on a slow runner.
    let earliest = crate::support::now() + 300;
    let slot = earliest.div_euclid(DAY) * DAY + 8 * 3600 + 20 * 60;
    let now = slot + if slot < earliest { DAY } else { 0 };
    let server = crate::sports_playback::streams();
    let (playlist, xml) = iptv_app::generated_premier_league_lineup(scenario, now, |index| {
        server.url(&format!("/a.m3u8?channel={index}"))
    });
    let guide = home.path().join("synthetic-journey.xml");
    std::fs::write(&guide, xml).unwrap();
    let mut settings = Settings::new();
    for (key, value) in [
        (keys::SPORTS_ENABLED.as_str(), Value::Bool(true)),
        (keys::CLOCK.as_str(), Value::choice("h12")),
        (keys::SPORTS_ESPN_FIXTURES.as_str(), Value::Bool(consent)),
        ("general.resume_last_channel", Value::Bool(false)),
        ("guide.autoplay", Value::Bool(false)),
        ("guide.switch_delay", Value::ms(DELAY.as_millis() as i64)),
        ("epg.update", Value::choice("on_request")),
    ] {
        settings.set(key, value).unwrap();
    }
    let mut fixture = launch_playlist(
        home,
        settings,
        true,
        &playlist,
        |path, source| {
            let mut store = open_database(path).unwrap();
            store
                .set_guide_sources(
                    source,
                    &[GuideSource {
                        feed: iptv_epg::FeedId(509),
                        provider_index: None,
                        url: SecretUrl::new(guide.to_string_lossy()),
                        name: Some("Synthetic Sports guide".into()),
                        enabled: true,
                        shift_minutes: 0,
                    }],
                )
                .unwrap();
            if follow {
                let team = iptv_app::premier_league_team_key("THU").unwrap();
                store
                    .set_sports_follow(&SportsPreference::Team(team.0), true)
                    .unwrap();
            }
        },
        |config| {
            config.environment.idiom = Idiom::Tv;
            config.clock =
                nsh_core::time::Clock::manual(UNIX_EPOCH + Duration::from_secs(now as u64));
        },
        |_| {},
    );
    step(
        fixture
            .app
            .wait_for_within("text:Generated Evening News", WAIT),
    );
    (fixture, server)
}

fn wait_selected(app: &mut Headless, selector: &str) {
    let result = app.wait_until(selector, WAIT, |screen| {
        screen
            .accessibility_state(selector)
            .is_ok_and(|state| state.selected)
    });
    assert!(
        result.is_ok(),
        "expected focus on {selector}; empty state: {:?}",
        app.screen()
            .layout_nodes()
            .into_iter()
            .filter_map(|node| {
                let text = node.text?.text;
                (text.text.contains("coverage")
                    || text.text.contains("airings")
                    || text.text.contains("fixtures"))
                .then(|| text.text.clone())
            })
            .collect::<Vec<_>>(),
    );
}

#[test]
fn saved_club_starts_fetching_in_live_tv_and_opens_focused() {
    fn here() {}
    let scenario = PremierLeagueScenario::Matchday;
    let Some(home) = home(std::any::type_name_of_val(&here), scenario) else {
        return;
    };
    let (mut fixture, _server) = launch(home, scenario, true, true);
    let app = &mut fixture.app;
    step(
        app.wait_outside("saved club fetch starts in Live TV", WAIT, || {
            premier_league_fixture_requests() >= 1
        }),
    );
    assert_eq!(premier_league_fixture_requests(), 1);
    release_premier_league_fixtures(true);
    open_rail_item(app, "Sports hub");
    wait_text(app, "sports-focused-event", THORNWICK);
    wait_selected(app, CLUB_GAME);
    wait_text(app, "sports-event-time", "Live · Kick-off 7:30 AM");
    wait_hub_hint(app, "OK: watch live or from kick-off");
}

#[test]
fn loading_club_keeps_visible_focus_when_fixtures_arrive() {
    fn here() {}
    let scenario = PremierLeagueScenario::Break;
    let Some(home) = home(std::any::type_name_of_val(&here), scenario) else {
        return;
    };
    let (mut fixture, _server) = launch(home, scenario, true, true);
    let app = &mut fixture.app;
    step(
        app.wait_outside("startup requested the saved league", WAIT, || {
            premier_league_fixture_requests() >= 1
        }),
    );
    assert_eq!(premier_league_fixture_requests(), 1);
    open_rail_item(app, "Sports hub");
    // The guide has no league fixtures it could project on its own.
    wait_selected(app, "role:button[Loading matches…]");
    assert!(!app.shows("Sports guide coverage is unavailable"));
    release_premier_league_fixtures(true);
    wait_selected(app, "role:button[/Next match.*Calderby Rovers/]");
}

#[test]
fn opening_league_requests_its_fixtures_and_failure_focuses_retry() {
    fn here() {}
    let scenario = PremierLeagueScenario::Break;
    let Some(home) = home(std::any::type_name_of_val(&here), scenario) else {
        return;
    };
    let (mut fixture, _server) = launch(home, scenario, false, true);
    let app = &mut fixture.app;
    open_rail_item(app, "Sports hub");
    step(app.wait_for(LEAGUE_TAB));
    assert_eq!(premier_league_fixture_requests(), 0);
    step(app.press(LEAGUE_TAB));
    step(
        app.wait_outside("selected league starts fetching", WAIT, || {
            premier_league_fixture_requests() > 0
        }),
    );
    release_premier_league_fixtures(false);
    wait_selected(app, "id:sports-screen >> role:button[Try again]");
    step(app.wait_for("text:Matches couldn't be loaded. Your channels still work."));
    let prior = premier_league_fixture_requests();
    release_premier_league_fixtures(true);
    step(app.run_for(Duration::from_secs(2)));
    step(app.press_key("enter"));
    step(app.wait_outside("Try again requests fixtures", WAIT, || {
        premier_league_fixture_requests() > prior
    }));
    step(app.wait_for("id:sports-next-schedule"));
    assert!(!app.screen().matches("id:sports-team-row").unwrap());
}

#[test]
fn saved_club_without_fixture_consent_makes_no_request() {
    fn here() {}
    let scenario = PremierLeagueScenario::Break;
    let Some(home) = home(std::any::type_name_of_val(&here), scenario) else {
        return;
    };
    let (mut fixture, _server) = launch(home, scenario, true, false);
    let app = &mut fixture.app;
    open_rail_item(app, "Sports hub");
    step(app.wait_for("id:sports-empty"));
    assert_eq!(premier_league_fixture_requests(), 0);
    assert!(!app.screen().matches(LEAGUE_TAB).unwrap());
}

#[test]
fn matchday_order_and_hints_follow_the_focused_cell() {
    fn here() {}
    let scenario = PremierLeagueScenario::Matchday;
    let Some(home) = home(std::any::type_name_of_val(&here), scenario) else {
        return;
    };
    let (mut fixture, _server) = launch(home, scenario, true, true);
    let app = &mut fixture.app;
    release_premier_league_fixtures(true);
    open_rail_item(app, "Sports hub");
    step(app.press(LEAGUE_TAB));
    wait_text(app, "sports-team-name", "Riverhall Borough");

    let screen = app.screen();
    let texts = screen.texts();
    let row = |name: &str| texts.iter().position(|text| *text == name).unwrap();
    assert!(row("Thornwick United") < row("Calderby Rovers"));
    assert!(row("Calderby Rovers") < row("Riverhall Borough"));
    assert!(row("Riverhall Borough") < row("Saltmarsh Town"));
    assert!(row("Saltmarsh Town") < row("Abbotsleigh"));
    assert!(!has_text(screen, "sports-team-name", "West Halden United"));

    focus_down_to(app, "Dunmoor Forest – Northaven City");
    wait_hub_hint(app, "OK: see the channels");

    focus_down_to(app, "Eastmere Athletic – Wrenfield Wanderers");
    wait_hub_hint(app, "OK: preview · OK again: full screen");
    let before = iptv_app::player_opens(0);
    step(app.press_key("enter"));
    step(app.run_for(DELAY));
    wait_open(app, before);
    wait_hub_hint(app, "OK: full screen");
    step(app.wait_for("id:sports-preview >> text:Preview · OK for full screen"));

    focus_down_to(app, "Saltmarsh Town – Thornwick City");
    wait_hub_hint(app, "OK: see the reminder");

    focus_down_to(app, "Abbotsleigh – Kestrel Park Rangers");
    wait_hub_hint(app, "OK: see the replay");
    wait_text(app, "sports-event-time", "Full time · Kick-off 5:00 AM");
}

fn focus_down_to(app: &mut Headless, title: &str) {
    for _ in 0..18 {
        if has_text(app.screen(), "sports-focused-event", title) {
            return;
        }
        step(app.press_key("down"));
    }
    wait_text(app, "sports-focused-event", title);
}

#[test]
fn update_guide_changes_watch_evidence_without_moving_the_saved_club() {
    fn here() {}
    let scenario = PremierLeagueScenario::Matchday;
    let Some(home) = home(std::any::type_name_of_val(&here), scenario) else {
        return;
    };
    let (mut fixture, _server) = launch(home, scenario, true, true);
    let guide = fixture.home.path().join("synthetic-journey.xml");
    let app = &mut fixture.app;
    release_premier_league_fixtures(true);
    open_rail_item(app, "Sports hub");
    wait_text(app, "sports-focused-event", THORNWICK);
    wait_hub_hint(app, "OK: watch live or from kick-off");
    wait_selected(app, CLUB_GAME);

    let mut contents = std::fs::read_to_string(&guide).unwrap();
    for title in [
        "Live: Premier League: Thornwick Utd v Calderby",
        "Premier League: Thornwick United v Calderby Rovers",
    ] {
        let prior = format!("<title>{title}</title><category>Premier League</category>");
        assert!(contents.contains(&prior));
        contents = contents.replace(
            &prior,
            "<title>Generated Studio Update</title><category>News</category>",
        );
    }
    std::fs::write(guide, contents).unwrap();
    step(app.press("id:sports-screen >> role:button[Update guide]"));
    wait_hub_hint(app, "OK: see the channels");
    wait_text(app, "sports-focused-event", THORNWICK);
    wait_selected(app, CLUB_GAME);
}

fn wait_hub_hint(app: &mut Headless, hint: &str) {
    let result = app.wait_until(hint, WAIT, |screen| {
        has_text(screen, "sports-ok-hint", hint)
    });
    if result.is_err() {
        let states: Vec<_> = app
            .screen()
            .layout_nodes()
            .into_iter()
            .filter_map(|node| {
                let id = node.test_id?;
                if matches!(
                    id.as_ref(),
                    "sports-ok-hint"
                        | "sports-watch-state"
                        | "sports-event-time"
                        | "sports-focused-event"
                ) {
                    Some((id, node.text?.text.text.clone()))
                } else {
                    None
                }
            })
            .collect();
        panic!("Missing hint {hint:?}. Hub header showed {states:?}");
    }
}

#[test]
fn saving_a_club_starts_discovery_in_today() {
    fn here() {}
    let scenario = PremierLeagueScenario::Matchday;
    let Some(home) = home(std::any::type_name_of_val(&here), scenario) else {
        return;
    };
    let (mut fixture, _server) = launch(home, scenario, false, true);
    let app = &mut fixture.app;
    open_rail_item(app, "Sports hub");
    let team = "role:button[Thornwick United]";
    // The guide names the club before its league has been fetched.
    step(app.wait_for(team));
    step(app.long_press(team));
    let save = "id:menu-panel >> role:menuitem[Add Thornwick United to Favorites]";
    step(app.wait_for(save));
    assert_eq!(premier_league_fixture_requests(), 0);
    step(app.press(save));
    step(
        app.wait_outside("saving the club requests its league", WAIT, || {
            premier_league_fixture_requests() > 0
        }),
    );
    release_premier_league_fixtures(true);
    step(app.wait_for("id:menu-panel >> role:menuitem[Remove Thornwick United from Favorites]"));
    step(app.press_key("escape"));
    step(app.wait_for_gone("id:menu-title", WAIT));
    wait_text(app, "sports-team-name", "Riverhall Borough");
}

#[test]
fn touch_hub_hides_remote_hints_and_keeps_the_preview_label_visible_in_portrait() {
    fn here() {}
    let scenario = PremierLeagueScenario::Matchday;
    let Some(home) = home(std::any::type_name_of_val(&here), scenario) else {
        return;
    };
    let (mut fixture, _server) = launch(home, scenario, true, true);
    let app = &mut fixture.app;
    release_premier_league_fixtures(true);
    open_rail_item(app, "Sports hub");
    wait_hub_hint(app, "OK: watch live or from kick-off");
    step(app.set_environment("touch and 130% text", |env| {
        env.idiom = Idiom::Pad;
        env.font_scale = 1.3;
    }));
    step(app.wait_for_gone("id:sports-ok-hint", WAIT));
    step(app.press(LEAGUE_TAB));
    focus_down_to(app, "Eastmere Athletic – Wrenfield Wanderers");
    let before = iptv_app::player_opens(0);
    step(app.press_key("enter"));
    step(app.run_for(DELAY));
    wait_open(app, before);
    step(app.set_viewport(Size::new(px(390.0), px(740.0))));
    step(app.wait_for("id:sports-agenda >> id:sports-preview >> text:Current preview"));
    let screen = app.screen();
    let label = screen
        .id("id:sports-preview >> text:Current preview")
        .unwrap();
    let node = screen
        .layout_nodes()
        .into_iter()
        .find(|node| node.id == label)
        .unwrap();
    let text = node.text.unwrap();
    let natural = ApproxTextEngine.measure(&ApproxTextEngine.prepare(&text.text), None);
    assert!(natural.width <= text.content.size.width, "{text:?}");
}

#[test]
fn portrait_today_leads_with_the_saved_live_match_and_restores_its_full_row() {
    fn here() {}
    let scenario = PremierLeagueScenario::Matchday;
    let Some(home) = home(std::any::type_name_of_val(&here), scenario) else {
        return;
    };
    let (mut fixture, _server) = launch(home, scenario, true, true);
    let app = &mut fixture.app;
    release_premier_league_fixtures(true);
    open_rail_item(app, "Sports hub");
    wait_text(app, "sports-focused-event", THORNWICK);
    // The guide alone already names the club. Wait for the fixture kick-off
    // before switching to touch so the next match has its channel choices.
    wait_text(app, "sports-event-time", "Live · Kick-off 7:30 AM");
    step(app.set_environment("portrait touch and 130% text", |env| {
        env.idiom = Idiom::Pad;
        env.font_scale = 1.3;
    }));
    step(app.set_viewport(Size::new(px(540.0), px(880.0))));
    let live = format!("id:sports-agenda-events >> role:button[{THORNWICK}]");
    step(app.wait_for(&live));
    let first = "id:sports-agenda-events >> id:sports-agenda-event >> nth=0";
    let first_game = app
        .screen()
        .accessibility(Some(first))
        .unwrap()
        .unwrap()
        .name;

    // Recenter the agenda at the saved club's match.
    step(app.press("id:sports-agenda-actions >> role:button[Now]"));
    let list = app
        .screen()
        .layout("id:sports-agenda-events")
        .unwrap()
        .unwrap()
        .bounds;
    let saved = app.screen().layout(&live).unwrap().unwrap().bounds;
    assert!(
        saved.is_contained_within(&list),
        "{saved:?} outside {list:?}"
    );

    // Leave the selected match, open its options, and return to the list.
    let other = "Dunmoor Forest – Northaven City";
    let other_card = format!("id:sports-agenda-events >> role:button[{other}]");
    step(app.wait_for(&other_card));
    step(app.press(&other_card));
    wait_panel_title(app, other);
    step(app.back());
    step(app.wait_for_gone("id:menu-title", WAIT));
    step(app.wait_until(
        "complete restored agenda row below the toolbar",
        WAIT,
        |screen| {
            let list = screen
                .layout("id:sports-agenda-events")
                .unwrap()
                .unwrap()
                .bounds;
            let Some(selected) = screen.layout(&other_card).unwrap() else {
                return false;
            };
            selected.bounds.is_contained_within(&list)
                && screen.layout_nodes().iter().all(|row| {
                    let top = row.bounds.origin.y;
                    row.hidden
                        || row.test_id.as_deref() != Some("sports-agenda-event")
                        || top >= list.origin.y
                        || top + row.bounds.size.height <= list.origin.y
                })
        },
    ));
    assert_eq!(first_game, THORNWICK);
}

#[test]
fn a_canceled_startup_fixture_warmup_does_not_restart_on_hub_close() {
    fn here() {}
    let scenario = PremierLeagueScenario::Break;
    let Some(home) = home(std::any::type_name_of_val(&here), scenario) else {
        return;
    };
    let (mut fixture, _server) = launch(home, scenario, true, true);
    let app = &mut fixture.app;
    step(
        app.wait_outside("the cold-start fixture request", WAIT, || {
            premier_league_fixture_requests() >= 1
        }),
    );
    assert_eq!(premier_league_fixture_requests(), 1);
    open_rail_item(app, "Sports hub");
    step(app.wait_outside(
        "the browse request replaces the startup request",
        WAIT,
        || premier_league_fixture_requests() >= 2,
    ));
    assert_eq!(premier_league_fixture_requests(), 2);
    step(app.back());
    step(app.wait_for_gone("id:sports-screen", WAIT));
    let unexpected = app.wait_outside(
        "a duplicate startup request",
        Duration::from_secs(1),
        || premier_league_fixture_requests() > 2,
    );
    assert!(
        unexpected.is_err(),
        "closing Sports restarted the canceled startup request"
    );
    assert_eq!(premier_league_fixture_requests(), 2);
}
