//! Saved club rows and their actions on the generated schedule and guide.

use std::time::{Duration, UNIX_EPOCH};

use iptv_app::{PremierLeagueScenario, generated_premier_league_lineup, premier_league_team_key};
use iptv_library::inspection::SportsPreference;
use iptv_providers::SecretUrl;
use iptv_settings::{Settings, Value};
use iptv_store_sqlite::GuideSource;
use nsh_core::{ApproxTextEngine, Size, TextEngine, platform::Idiom, prelude::px};

use crate::{
    Headless,
    browse_fixture::open_rail_item,
    isolated::{Home, open_database},
    personalization::{Fixture, launch_playlist, step},
    sports_playback::{WAIT, wait_open},
};

const DAY: i64 = 86_400;
const CLUB: &str = "id:sports-absence";
const REMIND: &str = "id:menu-panel >> role:menuitem[/^Remind me 10 minutes before kick-off/]";
const SAVED: &str = "id:menu-panel >> role:menuitem[/^Reminder set/]";
const CANCEL: &str = "id:menu-panel >> role:menuitem[Cancel reminder]";
const CUP: &str = "id:sports-club-cup";
const NEXT: &str = "id:sports-next-schedule";

fn home(test: &str, scenario: PremierLeagueScenario) -> Option<Home> {
    crate::isolated::run_with_env(
        test,
        &[
            ("PATINA_SPORTS_HUB", "1"),
            ("PATINA_TEST_SPORTS_FIXTURES", scenario.fixture_name()),
            ("IPTV_TEST_USE_ENGINE_WALL_CLOCK", "1"),
            ("IPTV_TEST_UTC_OFFSET_MINUTES", "0"),
            ("TZ", "UTC0"),
        ],
    )
}

fn launch(
    home: Home,
    scenario: PremierLeagueScenario,
    club: &str,
    blocked: Option<&str>,
) -> (Fixture, crate::support::Server, i64) {
    let earliest = crate::support::now() + 300;
    let morning = earliest.div_euclid(DAY) * DAY + 8 * 3_600 + 20 * 60;
    let now = morning + if morning < earliest { DAY } else { 0 };
    let server = crate::sports_playback::streams();
    let (playlist, xml) = generated_premier_league_lineup(scenario, now, |index| {
        server.url(&format!("/a.m3u8?channel={index}"))
    });
    let guide = home.path().join("generated-club-guide.xml");
    std::fs::write(&guide, xml).unwrap();
    let mut settings = Settings::new();
    for (key, value) in [
        ("sports.enabled", Value::Bool(true)),
        ("guide.espn_fixtures", Value::Bool(true)),
        ("guide.autoplay", Value::Bool(false)),
        (
            "guide.switch_delay",
            Value::ms(crate::sports_playback::DELAY.as_millis() as i64),
        ),
        ("general.resume_last_channel", Value::Bool(false)),
        ("general.clock", Value::choice("h12")),
        ("parental.live_enabled", Value::Bool(blocked.is_some())),
        (
            "parental.unlock_window",
            Value::choice("until_unblocked_channel"),
        ),
        (
            "guide.switch_delay",
            Value::ms(crate::sports_playback::DELAY.as_millis() as i64),
        ),
        ("epg.update", Value::choice("on_request")),
    ] {
        settings.set(key, value).unwrap();
    }
    let mut fixture = launch_playlist(
        home,
        settings,
        &playlist,
        |path, source| {
            let mut store = open_database(path).unwrap();
            store
                .set_guide_sources(
                    source,
                    &[GuideSource {
                        feed: iptv_epg::FeedId(521),
                        provider_index: None,
                        url: SecretUrl::new(guide.to_string_lossy()),
                        name: Some("Generated club guide".into()),
                        enabled: true,
                        shift_minutes: 0,
                    }],
                )
                .unwrap();
            let team = premier_league_team_key(club).unwrap();
            store
                .set_sports_follow(&SportsPreference::Team(team.0), true)
                .unwrap();
            if let Some(blocked) = blocked {
                let parsed = iptv_providers::m3u::parse_m3u(&playlist);
                let channel = parsed
                    .channels
                    .items
                    .iter()
                    .find(|item| item.name == blocked)
                    .unwrap();
                crate::resume_favorites::set_pin(&mut store);
                store
                    .set_parental_blocked(
                        &iptv_core::parental::Target::live(source.0, channel.id.as_str()),
                        true,
                    )
                    .unwrap();
            }
        },
        |config| {
            config.environment.idiom = Idiom::Tv;
            config.environment.notifications = true;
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
    (fixture, server, now)
}

fn selected(app: &mut Headless, selector: &str) {
    let result = app.wait_until(selector, WAIT, |screen| {
        screen
            .accessibility_state(selector)
            .is_ok_and(|state| state.selected)
    });
    assert!(
        result.is_ok(),
        "expected focus on {selector}; Sports text: {:?}",
        sports_text(app)
    );
}

fn sports_text(app: &Headless) -> Vec<String> {
    app.screen()
        .texts()
        .into_iter()
        .filter(|text| {
            [
                "Reminder",
                "Pennyford",
                "played",
                "Abbotsleigh",
                "Next match",
                "No match",
                "No league",
                "No replay",
                "incomplete",
                "Loading matches",
                "Play from",
                "Notify",
                "Full time",
            ]
            .iter()
            .any(|word| text.contains(word))
        })
        .map(str::to_owned)
        .collect()
}

#[test]
fn moved_home_fixture_keeps_the_club_first() {
    fn here() {}
    let scenario = PremierLeagueScenario::ClubRows;
    let Some(home) = home(std::any::type_name_of_val(&here), scenario) else {
        return;
    };
    let (mut fixture, _server, _) = launch(home, scenario, "FHA", None);
    let app = &mut fixture.app;
    open_rail_item(app, "Sports hub");
    selected(
        app,
        "id:sports-team-row >> nth=0 >> role:button[/Next match.*at home to West Halden United/]",
    );
    step(
        app.wait_for("text:/No league match this week.*Next match.*at home to West Halden United/"),
    );
    step(app.wait_for("text:OK: see the reminder"));
}

#[test]
fn a_partial_window_allows_a_reminder_and_reopens_on_safe_status() {
    fn here() {}
    let scenario = PremierLeagueScenario::BreakPartial;
    let Some(home) = home(std::any::type_name_of_val(&here), scenario) else {
        return;
    };
    let (mut fixture, _server, _) = launch(home, scenario, "THU", None);
    let app = &mut fixture.app;
    open_rail_item(app, "Sports hub");
    selected(app, "role:button[/^Next match.*Calderby Rovers/]");
    assert!(!app.shows("No league match this week"));
    step(app.press_key("enter"));
    step(app.wait_for(REMIND));
    step(app.wait_for("id:menu-panel >> text:Shows while Patina is open"));
    step(app.press_key("enter"));
    step(app.wait_for_gone(REMIND, WAIT));
    let result = app.wait_for("id:sports-club-reminder-status");
    assert!(
        result.is_ok(),
        "saved reminder status: {:?}",
        sports_text(app)
    );
    step(app.wait_for("text:/The message appears if Patina is open then/"));
    step(app.press_key("enter"));
    step(app.wait_for(SAVED));
    step(app.press_key("enter"));
    step(app.wait_for(CANCEL));
    assert!(app.screen().matches(SAVED).unwrap());
    step(app.press_key("down"));
    step(app.press_key("enter"));
    step(app.wait_for_gone(CANCEL, WAIT));
    step(app.wait_for_gone("id:sports-club-reminder-status", WAIT));
}

#[test]
fn a_certified_empty_week_jumps_to_the_next_fixture_day() {
    fn here() {}
    let scenario = PremierLeagueScenario::Break;
    let Some(home) = home(std::any::type_name_of_val(&here), scenario) else {
        return;
    };
    let (mut fixture, _server, _) = launch(home, scenario, "THU", None);
    let app = &mut fixture.app;
    open_rail_item(app, "Sports hub");
    selected(app, "role:button[/No league match this week.*Next match/]");
    step(app.wait_for("id:sports-next-schedule >> text:/^Next Premier League matches /"));
    step(app.press_key("up"));
    selected(app, NEXT);
    step(app.press_key("enter"));
    step(app.wait_for_gone(NEXT, WAIT));
    step(app.wait_for("role:cell[/Thornwick United – Calderby Rovers/]"));
}

#[test]
fn without_a_fixture_the_club_panel_explains_the_horizon() {
    fn here() {}
    let scenario = PremierLeagueScenario::BreakLong;
    let Some(home) = home(std::any::type_name_of_val(&here), scenario) else {
        return;
    };
    let (mut fixture, _server, _) = launch(home, scenario, "THU", None);
    let app = &mut fixture.app;
    open_rail_item(app, "Sports hub");
    selected(app, "role:button[No match in the next two weeks]");
    step(app.press(CLUB));
    step(app.wait_for("id:menu-panel >> text:Patina looks two weeks ahead."));
    assert!(!app.screen().matches(REMIND).unwrap());
}

#[test]
fn without_a_fixture_a_partial_horizon_stays_uncertain() {
    fn here() {}
    let scenario = PremierLeagueScenario::BreakPartialMissing;
    let Some(home) = home(std::any::type_name_of_val(&here), scenario) else {
        return;
    };
    let (mut fixture, _server, _) = launch(home, scenario, "THU", None);
    let app = &mut fixture.app;
    open_rail_item(app, "Sports hub");
    step(app.press("id:sports-groups >> role:tab[Premier League]"));
    // A different club's fixture shows the partial response has been published.
    step(app.wait_for("role:cell[/Thornwick City.*Saltmarsh Town/]"));
    let words = "Fixture coverage is incomplete or out of date";
    let status = format!("{CLUB} >> text:{words}");
    let unqualified = format!("{CLUB} >> text:No match in the next two weeks");
    step(app.wait_until(
        "the fixture response settles the club row",
        WAIT,
        |screen| screen.matches(&status).unwrap() || screen.matches(&unqualified).unwrap(),
    ));
    assert!(
        app.screen().matches(&status).unwrap(),
        "expected uncertainty in the row, got {:?}",
        sports_text(app)
    );
    step(app.press(CLUB));
    let panel_status = format!("id:menu-panel >> text:{words}");
    step(app.wait_for(&panel_status));
    assert!(!app.screen().matches(REMIND).unwrap());
    step(app.back());
    step(app.wait_for_gone(&panel_status, WAIT));
    step(app.set_environment("portrait touch", |env| env.idiom = Idiom::Pad));
    step(app.set_viewport(Size::new(px(540.0), px(880.0))));
    step(app.wait_for(&format!("id:sports-agenda-absence >> text:{words}")));
    assert!(!app.shows("No match in the next two weeks"));
    assert!(!app.screen().matches(REMIND).unwrap());
}

#[test]
fn the_finished_panel_hides_a_relocked_replay_in_the_cached_snapshot() {
    use crate::{resume_favorites::unlock, sports_playback::DELAY, sports_ui::wait_panel_title};

    fn here() {}
    let scenario = PremierLeagueScenario::ClubRows;
    let Some(home) = home(std::any::type_name_of_val(&here), scenario) else {
        return;
    };
    let channel = "Meridian Sport 1";
    let (mut fixture, _server, _) = launch(home, scenario, "ABB", Some(channel));
    let app = &mut fixture.app;
    let opens = iptv_app::player_opens(0);
    step(app.press("id:guide-groups >> role:tab[Regional Sports]"));
    step(app.press("id:guide-row >> label:/Meridian Sport 1$/"));
    step(app.run_for(DELAY));
    unlock(app);
    crate::parental::wait_for_unlock(app);
    wait_open(app, opens);

    let game = "Abbotsleigh – Kestrel Park Rangers";
    let title = "id:menu-title >> text:Abbotsleigh – Kestrel Park Rangers";
    let game_row =
        "id:sports-team-row >> nth=0 >> role:cell[/Abbotsleigh – Kestrel Park Rangers.*Full time/]";
    let final_row = "id:sports-team-row >> nth=0 >> role:cell[/Abbotsleigh – Kestrel Park Rangers.*Full time.*Replay until/]";
    let replay = "id:menu-panel >> role:menuitem[/^Watch from kick-off.*Meridian Sport 1/]";
    open_rail_item(app, "Sports hub");
    reveal_finished_game(app);
    selected(app, game_row);
    step(app.press_key("enter"));
    step(app.wait_for(replay));
    step(app.back());
    step(app.wait_for_gone(title, WAIT));
    step(app.wait_for(final_row));
    step(app.back());
    step(app.wait_for_gone("id:sports-screen", WAIT));

    let release = crate::sports_playback::hold_analysis(app);
    let opens = iptv_app::player_opens(0);
    step(app.press("id:guide-row >> label:/Meridian Sport 2$/"));
    step(app.run_for(DELAY));
    wait_open(app, opens);
    open_rail_item(app, "Sports hub");
    reveal_finished_game(app);
    selected(app, game_row);
    let has_cached_expiry = app.screen().matches(final_row).unwrap();
    step(app.press_key("enter"));
    wait_panel_title(app, game);
    assert_eq!(
        (
            app.screen()
                .matches("id:menu-panel >> text:/Meridian Sport 1/")
                .unwrap(),
            has_cached_expiry,
        ),
        (false, false),
        "the relocked replay and its expiry must both be hidden"
    );
    step(app.wait_for("id:menu-panel >> text:No replay kept"));
    release
        .send(())
        .expect("analysis hold expired during cached Sports checks");
}

#[test]
fn the_cup_line_plays_through_live_tv() {
    fn here() {}
    let scenario = PremierLeagueScenario::ClubRows;
    let Some(home) = home(std::any::type_name_of_val(&here), scenario) else {
        return;
    };
    let (mut fixture, _server, _) = launch(home, scenario, "WHU", None);
    let app = &mut fixture.app;
    open_rail_item(app, "Sports hub");
    let result = app.wait_for("role:button[/From the guide: County Shield.*West Halden United v Pennyford Town.*Meridian Sport 2.*Not verified/]");
    assert!(result.is_ok(), "cup row: {:?}", sports_text(app));
    step(app.wait_for("text:/Next match.*away at Fenwick & Holme Albion/"));
    assert!(!app.shows("No match in the next two weeks"));
    step(app.set_environment("130% text", |env| env.font_scale = 1.3));
    step(app.set_viewport(Size::new(px(960.0), px(540.0))));
    assert_cup_qualifier_fits(app);
    step(app.set_environment("portrait touch", |env| env.idiom = Idiom::Pad));
    step(app.set_viewport(Size::new(px(540.0), px(880.0))));
    step(app.wait_for("id:sports-agenda-events >> id:sports-club-cup"));
    assert_cup_qualifier_fits(app);
    step(app.set_environment("TV remote", |env| env.idiom = Idiom::Tv));
    step(app.set_viewport(Size::new(px(960.0), px(540.0))));
    step(app.wait_for("id:sports-timeline >> id:sports-club-cup"));
    let opens = iptv_app::player_opens(0);
    step(app.press_key("right"));
    selected(app, CUP);
    step(app.press_key("enter"));
    wait_open(app, opens);
}

fn assert_cup_qualifier_fits(app: &Headless) {
    let screen = app.screen();
    let cup = screen.id(CUP).unwrap();
    let nodes = screen.layout_nodes();
    let text = nodes
        .iter()
        .find_map(|node| (node.parent == cup && !node.hidden).then_some(node.text.as_ref())?)
        .expect("the cup action has visible text");
    let label = &text.text.text;
    let qualifier = "Not verified";
    let end = label
        .find(qualifier)
        .expect("the visible cup line includes its qualifier")
        + qualifier.len();
    let mut prefix = (*text.text).clone();
    prefix.text.truncate(end);
    let natural = ApproxTextEngine.measure(&ApproxTextEngine.prepare(&prefix), None);
    assert!(
        natural.width <= text.content.size.width,
        "cup certainty falls outside its text box: {label:?} ({natural:?}, {:?})",
        text.content.size
    );
}

#[test]
fn saved_club_timeline_fits_next_match_reminder_and_focused_cup() {
    fn here() {}
    let scenario = PremierLeagueScenario::ClubRows;
    let Some(home) = home(std::any::type_name_of_val(&here), scenario) else {
        return;
    };
    let (mut fixture, _server, _) = launch(home, scenario, "WHU", None);
    let app = &mut fixture.app;
    open_rail_item(app, "Sports hub");
    step(app.wait_for(CUP));
    step(app.wait_for("text:/Next match.*away at Fenwick & Holme Albion/"));
    selected(app, CLUB);
    step(app.press_key("enter"));
    step(app.press(REMIND));
    step(app.wait_for("id:sports-club-reminder-status"));

    for (idiom, width, height) in [(Idiom::Tv, 960.0, 540.0), (Idiom::Pad, 1024.0, 720.0)] {
        for scale in [1.0, 1.3] {
            step(app.set_environment("wide Sports geometry", |env| {
                env.idiom = idiom;
                env.font_scale = scale;
            }));
            step(app.set_viewport(Size::new(px(width), px(height))));
            step(app.wait_for("id:sports-timeline >> id:sports-club-reminder-status"));
            selected(app, CLUB);
            assert_club_row_fits(app, idiom, scale, false);

            step(app.press_key("right"));
            selected(app, CUP);
            assert_club_row_fits(app, idiom, scale, true);
            step(app.press_key("left"));
        }
    }
}

fn assert_club_row_fits(app: &Headless, idiom: Idiom, scale: f32, focused: bool) {
    let screen = app.screen();
    let nodes = screen.layout_nodes();
    let node = |id| nodes.iter().find(|node| node.id == id).unwrap();
    let club = node(screen.id(CLUB).unwrap());
    let cup = node(screen.id(CUP).unwrap());
    let programs = node(node(club.parent).parent);
    let row = node(programs.parent);
    let neighbors: Vec<_> = nodes
        .iter()
        .filter(|neighbor| {
            neighbor.id != row.id && neighbor.test_id == row.test_id && !neighbor.hidden
        })
        .collect();
    assert!(
        !neighbors.is_empty(),
        "{idiom:?} scale {scale}: expected a neighboring row"
    );
    let mut lines = 0;
    let mut cup_lines = Vec::new();
    for child in nodes.iter().filter(|child| {
        !child.hidden
            && child.text.is_some()
            && ([club.id, cup.id].contains(&child.parent)
                || node(child.parent).parent == cup.id
                || (child.test_id.as_deref() == Some("sports-team-name")
                    && node(child.parent).parent == row.id))
    }) {
        let parent = node(child.parent);
        let text = child.text.as_ref().unwrap();
        let context = format!(
            "{idiom:?} scale {scale}, cup focused={focused}, {:?}",
            text.text.text
        );
        assert!(
            child.bounds.is_contained_within(&parent.bounds),
            "{context}: {:?} outside {:?}",
            child.bounds,
            parent.bounds
        );
        assert!(
            child.bounds.is_contained_within(&row.bounds),
            "{context}: {:?} outside {:?}",
            child.bounds,
            row.bounds
        );
        for neighbor in &neighbors {
            assert!(
                child.bounds.origin.y + child.bounds.size.height <= neighbor.bounds.origin.y
                    || neighbor.bounds.origin.y + neighbor.bounds.size.height
                        <= child.bounds.origin.y,
                "{context} overlaps neighboring row {:?}",
                neighbor.bounds
            );
        }
        if child.parent == cup.id || node(child.parent).parent == cup.id {
            assert!(child.bounds.is_contained_within(&cup.bounds), "{context}");
            cup_lines.push(text);
        }
        lines += 1;
    }
    assert_eq!(lines, 5 + usize::from(focused), "{idiom:?} scale {scale}");
    assert!(cup_lines[0].text.text.starts_with("Not verified"));
    if focused {
        let details = cup_lines[1];
        assert_eq!(details.text.text, "Meridian Sport 2, 7:30 AM");
        let prepared = ApproxTextEngine.prepare(&details.text);
        let natural = ApproxTextEngine.measure(&prepared, None);
        assert!(
            natural.width <= details.content.size.width,
            "{idiom:?} scale {scale}: {details:?}"
        );
    }
}

#[test]
fn a_locked_cup_channel_stays_out_of_sports() {
    fn here() {}
    let scenario = PremierLeagueScenario::ClubRows;
    let Some(home) = home(std::any::type_name_of_val(&here), scenario) else {
        return;
    };
    let (mut fixture, _server, _) = launch(home, scenario, "WHU", Some("Meridian Sport 2"));
    let app = &mut fixture.app;
    open_rail_item(app, "Sports hub");
    selected(
        app,
        "role:button[/Next match.*away at Fenwick & Holme Albion/]",
    );
    // The unlocked feed proves the cup listings have been published.
    step(app.wait_for("role:button[/From the guide: County Shield.*Pennyford Town.*Meridian Sport 3.*Not verified/]"));
    assert!(
        !app.screen()
            .matches("role:button[/From the guide:.*Meridian Sport 2/]")
            .unwrap()
    );
}

#[test]
fn abandoned_club_fixture_does_not_keep_a_finished_row_or_replay() {
    fn here() {}
    let scenario = PremierLeagueScenario::ClubRows;
    let Some(home) = crate::isolated::run_with_env(
        std::any::type_name_of_val(&here),
        &[
            ("PATINA_SPORTS_HUB", "1"),
            ("PATINA_TEST_SPORTS_FIXTURES", scenario.fixture_name()),
            ("PATINA_TEST_PL_ABANDONED", "1"),
            ("IPTV_TEST_USE_ENGINE_WALL_CLOCK", "1"),
            ("IPTV_TEST_UTC_OFFSET_MINUTES", "0"),
            ("TZ", "UTC0"),
        ],
    ) else {
        return;
    };
    let (mut fixture, _server, _) = launch(home, scenario, "ABB", None);
    let app = &mut fixture.app;
    open_rail_item(app, "Sports hub");
    let result = "id:sports-team-row >> role:cell[/Abbotsleigh – Kestrel Park Rangers.*Full time/]";
    let next = "Abbotsleigh – Riverhall Borough";
    let loaded = app.wait_until("the followed club row has loaded", WAIT, |screen| {
        screen.matches(result).unwrap()
            || crate::sports_ui::has_text(screen, "sports-focused-event", next)
    });
    assert!(loaded.is_ok(), "Sports: {:?}", sports_text(app));
    assert!(
        !app.screen().matches(result).unwrap(),
        "the abandoned fixture was retained as a final: {:?}",
        sports_text(app)
    );
    crate::sports_ui::wait_text(app, "sports-focused-event", next);
    step(app.press("role:button[Show scores]"));
    step(app.wait_for("role:button[Hide scores]"));
    let screen = app.screen();
    assert!(
        !screen
            .matches("id:sports-team-row >> text:/Replay until/")
            .unwrap()
    );
    assert!(
        !screen
            .matches("id:sports-team-row >> text:/2[–:-]1/")
            .unwrap()
    );
}

#[test]
fn finished_club_stays_first_without_a_score_after_replay_expiry() {
    fn here() {}
    let scenario = PremierLeagueScenario::ClubRows;
    let Some(home) = home(std::any::type_name_of_val(&here), scenario) else {
        return;
    };
    let (mut fixture, _server, _) = launch(home, scenario, "ABB", None);
    let app = &mut fixture.app;
    open_rail_item(app, "Sports hub");
    reveal_finished_game(app);
    let final_row = "id:sports-team-row >> nth=0 >> role:cell[/Abbotsleigh – Kestrel Park Rangers.*Full time.*Replay until/]";
    selected(app, final_row);
    let timeline = app
        .screen()
        .accessibility(Some(final_row))
        .unwrap()
        .unwrap()
        .name;
    let retention = timeline
        .split(" · ")
        .find(|part| part.starts_with("Replay until "))
        .expect("the saved final's replay retention");
    wait_watch_state(app, retention);
    crate::sports_ui::wait_text(app, "sports-ok-hint", "OK: see the replay");
    assert_finished_score_hidden(app);
    step(app.press_key("enter"));
    let replay =
        "id:menu-panel >> role:menuitem[/^Watch from kick-off.*Meridian Sport 1.*Verified/]";
    selected(app, replay);
    assert!(
        !app.screen()
            .matches("id:menu-panel >> role:menuitem[/^Watch live/]")
            .unwrap()
    );
    step(app.back());
    step(app.wait_for_gone(replay, WAIT));
    // The replay expires a day after kickoff. The row lasts a day after the end.
    // Each clock jump starts an analysis on the worker thread. Keep the cached
    // snapshot until the end: an older result that lands after the hub reopens
    // would consume its entry focus before the current one arrives.
    let release = crate::sports_playback::hold_analysis(app);
    step(app.fast_forward(Duration::from_secs((DAY - 3 * 3_600) as u64)));
    let expired = "id:sports-team-row >> nth=0 >> role:cell[/Abbotsleigh – Kestrel Park Rangers.*Full time.*No replay kept/]";
    selected(app, expired);
    wait_watch_state(app, "No replay kept");
    crate::sports_ui::wait_text(app, "sports-ok-hint", "OK: see the channels");
    assert_finished_score_hidden(app);
    step(app.back());
    step(app.wait_for_gone("id:sports-screen", WAIT));
    step(app.fast_forward(Duration::from_secs(2 * 3_600)));
    open_rail_item(app, "Sports hub");
    step(app.wait_for("id:sports-screen"));
    crate::sports_ui::wait_text(
        app,
        "sports-focused-event",
        "Abbotsleigh – Riverhall Borough",
    );
    step(app.wait_for_gone(expired, WAIT));
    // The worker drops its hold after 10 real seconds. Fail if it did, so the
    // checks above cannot pass after the cached snapshot was already gone.
    release
        .send(())
        .expect("analysis hold expired during cached Sports checks");
}

fn reveal_finished_game(app: &mut Headless) {
    let arrow = "id:sports-team-row >> nth=0 >> role:button[/Abbotsleigh – Kestrel Park Rangers/]";
    selected(app, arrow);
    step(app.press(arrow));
}

fn wait_watch_state(app: &mut Headless, words: &str) {
    step(app.wait_until(words, WAIT, |screen| {
        screen.layout_nodes().iter().any(|node| {
            !node.hidden
                && node.test_id.as_deref() == Some("sports-watch-state")
                && node
                    .text
                    .as_ref()
                    .is_some_and(|text| text.text.text.contains(words))
        })
    }));
}

fn assert_finished_score_hidden(app: &Headless) {
    fn check_label(text: &str) {
        let compact: String = text.chars().filter(|c| !c.is_whitespace()).collect();
        assert!(
            !["1–1", "1-1", "1:1", "1−1"]
                .iter()
                .any(|value| compact.contains(value)),
            "the hidden draw was exposed in {text:?}"
        );
    }

    let screen = app.screen();
    // Includes all visible text, even when a text node has no accessibility role.
    for text in screen.texts() {
        check_label(text);
    }
    let mut pending = vec![
        screen
            .accessibility(Some("id:sports-screen"))
            .unwrap()
            .expect("Sports is open"),
    ];
    while let Some(node) = pending.pop() {
        for text in [
            node.label.as_deref(),
            Some(&node.name),
            node.description.as_deref(),
            node.value.as_deref(),
        ]
        .into_iter()
        .flatten()
        {
            check_label(text);
        }
        pending.extend(node.children);
    }
}

#[test]
fn a_reminder_moves_with_the_fixture_and_is_cancelled_when_the_time_is_lost() {
    fn here() {}
    let scenario = PremierLeagueScenario::ClubRows;
    let Some(home) = home(std::any::type_name_of_val(&here), scenario) else {
        return;
    };
    check_postponed_reminder(home, || iptv_app::move_generated_club_fixture(None));
}

#[test]
fn a_postponement_with_an_original_date_cancels_the_reminder() {
    fn here() {}
    let scenario = PremierLeagueScenario::ClubRows;
    let Some(home) = home(std::any::type_name_of_val(&here), scenario) else {
        return;
    };
    check_postponed_reminder(home, iptv_app::postpone_generated_club_fixture);
}

fn check_postponed_reminder(home: Home, postpone: impl FnOnce()) {
    let scenario = PremierLeagueScenario::ClubRows;
    let (mut fixture, _server, _) = launch(home, scenario, "FHA", None);
    let app = &mut fixture.app;
    open_rail_item(app, "Sports hub");
    selected(
        app,
        "role:button[/Next match.*at home to West Halden United/]",
    );
    step(app.press_key("enter"));
    step(app.wait_for(REMIND));
    step(app.press_key("enter"));
    step(app.wait_for("text:/Reminder set · .*7:20 AM/"));

    iptv_app::move_generated_club_fixture(Some(3_600));
    step(app.fast_forward(Duration::from_secs(16 * 60)));
    step(app.press("role:button[Update guide]"));
    let moved = app.wait_for("text:/Reminder set · .*8:20 AM/");
    assert!(moved.is_ok(), "moved reminder: {:?}", sports_text(app));

    postpone();
    step(app.fast_forward(Duration::from_secs(16 * 60)));
    step(app.press("role:button[Update guide]"));
    step(app.wait_for("text:Reminder cancelled · Time to be announced"));
    step(app.wait_for("text:Postponed · New date pending"));
    step(
        app.wait_outside("obsolete reminder removed from storage", WAIT, || {
            open_database(&fixture.path)
                .is_ok_and(|store| store.sports_reminders().is_ok_and(|prefs| prefs.is_empty()))
        }),
    );
}

#[test]
fn advance_reminder_skips_expired_passive_toast() {
    fn here() {}
    check_near_term_reminder(
        std::any::type_name_of_val(&here),
        ReminderSurface::Guide,
        true,
    );
}

#[test]
fn a_near_term_reminder_fires_once_in_the_guide() {
    fn here() {}
    check_near_term_reminder(
        std::any::type_name_of_val(&here),
        ReminderSurface::Guide,
        false,
    );
}

#[test]
fn a_near_term_reminder_fires_once_over_full_screen_live_tv() {
    fn here() {}
    check_near_term_reminder(
        std::any::type_name_of_val(&here),
        ReminderSurface::FullScreen,
        false,
    );
}

#[test]
fn a_near_term_reminder_fires_once_over_the_play_bar() {
    fn here() {}
    check_near_term_reminder(
        std::any::type_name_of_val(&here),
        ReminderSurface::PlayBar,
        false,
    );
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ReminderSurface {
    Guide,
    FullScreen,
    PlayBar,
}

fn check_near_term_reminder(test: &str, surface: ReminderSurface, expire: bool) {
    let scenario = PremierLeagueScenario::ClubRows;
    let Some(home) = home(test, scenario) else {
        return;
    };
    // Move the fixture to 13 minutes from now. With other games live, the
    // fixture cache will be stale by the time this alarm is due in 3 minutes.
    iptv_app::move_generated_club_fixture(Some(63 * 60 - 9 * DAY));
    let (mut fixture, _server, initial) = launch(home, scenario, "FHA", None);
    let app = &mut fixture.app;
    open_rail_item(app, "Sports hub");
    crate::sports_ui::wait_text(
        app,
        "sports-focused-event",
        "Fenwick & Holme Albion – West Halden United",
    );
    step(app.press_key("enter"));
    let alarm = iptv_runtime::boundary_delay::hold_next("sports_reminder", "armed");
    step(app.press(REMIND));
    step(app.wait_for("id:app-notice >> text:/Reminder set/"));
    // The saved notice confirms the write. Scheduling the timer takes a
    // separate guide read and must finish before moving the manual clock.
    step(app.wait_outside("the advance reminder is armed", WAIT, || alarm.is_entered()));
    alarm.release();
    if app.screen().matches("id:menu-title").unwrap() {
        step(app.back());
        step(app.wait_for_gone("id:menu-title", WAIT));
    }
    step(app.press("id:sports-corner-back"));
    step(app.wait_for_gone("id:sports-screen", WAIT));
    let guide = "id:guide-ui >> id:guide-row >> text:/^(★ )?Local A$/";
    step(app.wait_for(guide));
    if surface != ReminderSurface::Guide {
        let opens = iptv_app::player_opens(0);
        step(app.press(guide));
        step(app.run_for(crate::sports_playback::DELAY));
        wait_open(app, opens);
        step(app.press("id:guide-preview"));
        step(app.wait_for("id:player-banner >> text:/Local A/"));
        step(
            app.wait_until("guide leaves the accessibility tree", WAIT, |screen| {
                screen
                    .accessibility(Some(guide))
                    .is_ok_and(|node| node.is_none())
            }),
        );
    }

    let speech = crate::sports_watch::record_announcements(app);
    let notice = "id:app-notice >> text:/Fenwick & Holme Albion.*West Halden United.*Kick-off/";
    let deliveries = |texts: &Vec<String>| {
        texts
            .iter()
            .filter(|text| {
                text.starts_with("Fenwick & Holme Albion – West Halden United · Kick-off")
            })
            .count()
    };
    step(app.fast_forward(
        Duration::from_secs(179)
            - crate::sports_playback::DELAY * u32::from(surface != ReminderSurface::Guide),
    ));
    assert!(
        !app.screen().matches(notice).unwrap(),
        "reminder arrived early"
    );
    let focus = match surface {
        ReminderSurface::Guide => "id:guide-row >> label:/Local A/",
        ReminderSurface::PlayBar => {
            step(app.press_key("enter"));
            step(app.wait_for("id:play-bar-layer"));
            "id:play-bar-play-pause"
        }
        ReminderSurface::FullScreen => {
            assert!(app.screen().accessibility(Some(guide)).unwrap().is_none());
            assert!(!app.screen().matches("id:play-bar-layer").unwrap());
            ""
        }
    };
    let selected_before =
        (!focus.is_empty()).then(|| app.screen().accessibility_state(focus).unwrap().selected);
    let opens = iptv_app::player_opens(0);
    if expire {
        use crate::AppHeadlessExt;
        let resolved = iptv_runtime::boundary_delay::hold_next("sports_reminder", "resolved");
        let finished = iptv_runtime::boundary_delay::hold_next("sports_reminder", "finished");
        step(app.run_for(Duration::from_secs(1)));
        step(app.wait_outside("passive reply held", WAIT, || resolved.is_entered()));
        let end = initial + 13 * 60 + 120 * 60;
        app.clock()
            .set_system_time(std::time::UNIX_EPOCH + Duration::from_secs((end + 1) as u64));
        resolved.release();
        step(app.wait_outside("passive delivery complete", WAIT, || finished.is_entered()));
        app.assert_quiet(Duration::from_millis(50));
        assert!(!app.screen().matches(notice).unwrap());
        speech.never("expired passive announcement", |texts| {
            deliveries(texts) > 0
        });
        return;
    }
    step(app.run_for(Duration::from_secs(1)));
    step(app.wait_for_within(notice, WAIT));
    let heard = speech.wait(app, "the passive reminder was announced", WAIT, |texts| {
        deliveries(texts) > 0
    });
    assert_eq!(deliveries(&heard), 1);
    assert_eq!(app.screen().count(notice).unwrap(), 1);
    let toast = app
        .screen()
        .layout("id:app-notice")
        .unwrap()
        .unwrap()
        .bounds;
    if surface == ReminderSurface::PlayBar {
        let bar = app
            .screen()
            .layout("id:play-bar-panel")
            .unwrap()
            .unwrap()
            .bounds;
        assert!(
            toast.origin.y + toast.size.height <= bar.origin.y,
            "{toast:?} overlaps {bar:?}"
        );
    }
    assert!(
        app.screen()
            .matches("id:app-notice >> id:toast-bubble")
            .unwrap(),
        "the reminder is passive"
    );
    if let Some(expected) = selected_before {
        assert_eq!(
            app.screen().accessibility_state(focus).unwrap().selected,
            expected
        );
    }
    assert_eq!(iptv_app::player_opens(0), opens);
    step(app.run_for(Duration::from_secs(8)));
    step(app.wait_for_gone(notice, WAIT));
    // A guide refresh and returning to Sports must not present the same alarm again.
    if surface != ReminderSurface::Guide {
        step(app.back());
        if app.screen().accessibility(Some(guide)).unwrap().is_none() {
            step(app.back());
        }
        step(app.wait_for(guide));
    }
    open_rail_item(app, "Sports hub");
    step(app.press("role:button[Update guide]"));
    step(app.fast_forward(Duration::from_secs(30)));
    assert!(!app.screen().matches(notice).unwrap());
    speech.never("reminder was delivered twice", |texts| {
        deliveries(texts) > 1
    });
}

#[test]
fn a_saved_clubs_partial_fixture_reminder_fires_in_live_tv_after_relaunch() {
    fn here() {}
    let scenario = PremierLeagueScenario::BreakPartial;
    let Some(home) = home(std::any::type_name_of_val(&here), scenario) else {
        return;
    };
    let (fixture, _server, now) = launch(home, scenario, "THU", None);
    let Fixture {
        mut app,
        home: _home,
        ..
    } = fixture;
    open_rail_item(&mut app, "Sports hub");
    selected(&mut app, "role:button[/^Next match.*Calderby Rovers/]");
    assert!(!app.shows("No league match this week"));
    step(app.press_key("enter"));
    step(app.press(REMIND));
    step(app.wait_for("id:sports-club-reminder-status"));
    drop(app);

    let kickoff = now + 12 * DAY;
    let mut config = nsh_engine::EngineConfig::new(nsh_core::element::Root::of::<iptv_app::App>());
    config.environment.idiom = Idiom::Tv;
    config.environment.notifications = true;
    config.clock =
        nsh_core::time::Clock::manual(UNIX_EPOCH + Duration::from_secs((kickoff - 9 * 60) as u64));
    let mut app = Headless::start_controlled(config).unwrap();
    let opens = iptv_app::player_opens(0);
    step(app.wait_for_within(
        "id:app-notice >> text:/Thornwick United.*Calderby Rovers.*Kick-off/",
        WAIT,
    ));
    assert!(!app.screen().matches("id:sports-screen").unwrap());
    assert_eq!(iptv_app::player_opens(0), opens);
}

#[test]
fn relaunch_rebuilds_the_foreground_reminder_without_tuning() {
    fn here() {}
    let scenario = PremierLeagueScenario::ClubRows;
    let Some(home) = home(std::any::type_name_of_val(&here), scenario) else {
        return;
    };
    let (fixture, _server, now) = launch(home, scenario, "FHA", None);
    let Fixture { mut app, home, .. } = fixture;
    open_rail_item(&mut app, "Sports hub");
    selected(
        &mut app,
        "role:button[/Next match.*at home to West Halden United/]",
    );
    step(app.press_key("enter"));
    step(app.wait_for(REMIND));
    step(app.press_key("enter"));
    step(app.wait_for("id:sports-club-reminder-status"));
    drop(app);

    let kickoff = scenario.kickoff(now) + 9 * DAY;
    let mut config = nsh_engine::EngineConfig::new(nsh_core::element::Root::of::<iptv_app::App>());
    config.environment.idiom = Idiom::Tv;
    config.environment.notifications = true;
    config.clock =
        nsh_core::time::Clock::manual(UNIX_EPOCH + Duration::from_secs((kickoff - 9 * 60) as u64));
    let mut app = Headless::start_controlled(config).unwrap();
    let opens = iptv_app::player_opens(0);
    let reminder = "id:app-notice >> text:/Fenwick & Holme Albion.*West Halden United/";
    step(app.wait_for_within(reminder, WAIT));
    assert!(
        !app.screen()
            .matches("id:app-notice >> role:button[Watch]")
            .unwrap()
    );
    assert!(!app.screen().matches("id:sports-screen").unwrap());
    assert_eq!(iptv_app::player_opens(0), opens);

    // Retire the first toast while the reminder can still be delivered again.
    step(app.run_for(Duration::from_secs(15)));
    step(app.wait_for_gone(reminder, WAIT));
    let guide = home.path().join("generated-club-guide.xml");
    let xml = std::fs::read_to_string(&guide).unwrap();
    let start = iptv_epg::format_xmltv_time(kickoff - 3600);
    let stop = iptv_epg::format_xmltv_time(kickoff + 3600);
    let listing = format!(
        "<programme channel=\"pl-0\" start=\"{start}\" stop=\"{stop}\">\
         <title>Generated Evening Update</title><category>News</category></programme></tv>"
    );
    std::fs::write(guide, xml.replace("</tv>", &listing)).unwrap();
    open_rail_item(&mut app, "Sports hub");
    step(app.press("id:sports-screen >> role:button[Update guide]"));
    step(app.back());
    step(app.wait_for_gone("id:sports-screen", WAIT));
    step(app.wait_for_within("text:Generated Evening Update", WAIT));
    assert!(
        app.wait_for_within(reminder, Duration::from_secs(1))
            .is_err(),
        "refresh displayed the same reminder twice"
    );
}
