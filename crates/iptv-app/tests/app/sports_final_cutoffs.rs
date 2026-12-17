//! The followed final expires on the app clock for all three leagues.

use std::time::{Duration, UNIX_EPOCH};

use iptv_core::sports::{TeamKey, leagues};
use iptv_library::inspection::SportsPreference;
use iptv_settings::{Settings, Value, keys};
use nsh_core::{Size, platform::Idiom, prelude::px};
use nsh_testing::Screen;

use crate::{
    Headless,
    browse_fixture::open_rail_item,
    isolated::open_database,
    personalization::{launch_playlist, step},
    sports_playback::{WAIT, streams},
};

const DAY: i64 = 86_400;
const FINAL_ARROW: &str = "id:sports-team-row >> nth=0 >> role:button[/Birch Athletic/]";
const FINAL_ROW: &str = "id:sports-team-row >> nth=0 >> role:cell[/Birch Athletic/]";

fn check(here: &str, league: &str, kickoff: bool, league_tab: Option<&str>) {
    let boundary = if kickoff { "kickoff" } else { "24h" };
    let scenario = format!("d11:{league}:{boundary}");
    let Some(home) = crate::isolated::run_with_env(
        here,
        &[
            ("PATINA_SPORTS_HUB", "1"),
            ("PATINA_TEST_SPORTS_FIXTURES", &scenario),
            ("IPTV_TEST_USE_ENGINE_WALL_CLOCK", "1"),
            ("IPTV_TEST_UTC_OFFSET_MINUTES", "0"),
            ("TZ", "UTC0"),
        ],
    ) else {
        return;
    };
    let day = crate::support::now().div_euclid(DAY) * DAY;
    let before = day + if kickoff { 13 } else { 21 } * 3600 + 57 * 60 + 59;
    let cutoff = day
        + if kickoff {
            14 * 3600 + 2 * 60
        } else {
            22 * 3600 + 14 * 60
        };
    let server = streams();
    let playlist = format!(
        "#EXTM3U\n#EXTINF:-1 tvg-id=\"a\",Local A\n{}\n",
        server.url("/a.m3u8")
    );
    let mut settings = Settings::new();
    settings
        .set(keys::SPORTS_ENABLED.as_str(), Value::Bool(true))
        .unwrap();
    settings
        .set(keys::SPORTS_ESPN_FIXTURES.as_str(), Value::Bool(true))
        .unwrap();
    settings.set("guide.autoplay", Value::Bool(false)).unwrap();
    settings
        .set("general.resume_last_channel", Value::Bool(false))
        .unwrap();
    let sport = leagues::league(league).unwrap().espn.unwrap().sport;
    let team = TeamKey::fixture("generated-scoreboard", sport, league, "991201");
    let mut fixture = launch_playlist(
        home,
        settings,
        &playlist,
        |path, _| {
            open_database(path)
                .unwrap()
                .set_sports_follow(&SportsPreference::Team(team.0), true)
                .unwrap();
        },
        |config| {
            config.environment.idiom = Idiom::Tv;
            config.clock =
                nsh_core::time::Clock::manual(UNIX_EPOCH + Duration::from_secs(before as u64));
        },
        |_| {},
    );
    let app = &mut fixture.app;

    open_rail_item(app, "Sports hub");
    assert_final_focused(app, FINAL_ARROW);
    step(app.set_viewport(Size::new(px(1100.0), px(650.0))));
    assert_final_focused(app, FINAL_ARROW);
    // One second before the cutoff, whatever app time the launch and the hub's
    // store reads already used: a manual clock moves while waits pass real
    // time, and a store that answers late (`IPTV_TEST_BOUNDARY_DELAY_MS`)
    // lets a wait carry it past a fixed jump (category 3). The clock counts
    // fractions of a millisecond, so round up: truncating lands short of the
    // mark, and the step of one second below then stops just short of the
    // cutoff, with its timer due but never run.
    let left_ms = cutoff as f64 * 1000.0 - 1000.0 - app.clock().unix_ms();
    assert!(
        left_ms > 0.0,
        "the app is already past the cutoff: {left_ms} ms"
    );
    step(app.fast_forward(Duration::from_millis(left_ms.ceil() as u64)));
    assert_final_focused(app, FINAL_ARROW);
    if let Some(league_tab) = league_tab {
        for tab in [league_tab, "Favorites", "Today"] {
            enter_tab(app, tab);
            assert_final_focused(app, FINAL_ROW);
        }
    }
    // The cutoff's timer is armed in the app's instants and can come due a
    // fraction of a millisecond after the cutoff's wall-clock second, so a
    // step of exactly one second can stop short of it with the timer due but
    // never run. Drive app time until the final gives way, a little over the
    // one second left at most (category 3).
    step(app.run_until(
        "focused game against Elm Rovers",
        Duration::from_millis(1_100),
        |screen| focused(screen, "Elm Rovers"),
    ));
    if let Some(league_tab) = league_tab {
        for tab in [league_tab, "Favorites", "Today"] {
            enter_tab(app, tab);
            wait_for_focused(app, "Elm Rovers");
        }
    } else {
        enter_tab(app, "Today");
        step(app.wait_for_gone(FINAL_ROW, WAIT));
    }
    step(app.wait_for_gone(FINAL_ARROW, WAIT));
    step(app.back());
    step(app.wait_for_gone("id:sports-screen", WAIT));
    open_rail_item(app, "Sports hub");
    wait_for_focused(app, "Elm Rovers");
}

fn assert_final_focused(app: &mut Headless, selector: &str) {
    wait_for_focused(app, "Birch Athletic");
    step(app.wait_until(selector, WAIT, |screen| {
        screen
            .accessibility_state(selector)
            .is_ok_and(|state| state.selected)
    }));
}

fn wait_for_focused(app: &mut Headless, opponent: &str) {
    step(app.wait_until(
        &format!("focused game against {opponent}"),
        WAIT,
        |screen| focused(screen, opponent),
    ));
}

fn focused(screen: &Screen, opponent: &str) -> bool {
    screen.layout_nodes().into_iter().any(|node| {
        !node.hidden
            && node.test_id.as_deref() == Some("sports-focused-event")
            && node
                .text
                .is_some_and(|text| text.text.text.contains(opponent))
    })
}

fn enter_tab(app: &mut Headless, name: &str) {
    let tab = format!("id:sports-groups >> role:tab[{name}]");
    step(app.press(&tab));
    step(app.wait_until(&tab, WAIT, |screen| {
        screen
            .accessibility_state(&tab)
            .is_ok_and(|state| state.selected)
    }));
}

macro_rules! scenarios {
    ($($name:ident: ($league:literal, $kickoff:literal)),+ $(,)?) => {$ (
        #[test]
        fn $name() {
            fn here() {}
            check(std::any::type_name_of_val(&here), $league, $kickoff, None);
        }
    )+};
}

scenarios!(
    nfl_final_expires_at_next_kickoff: ("nfl", true),
    premier_league_final_expires_at_next_kickoff: ("premier-league", true),
    college_football_final_expires_at_next_kickoff: ("ncaaf", true),
    nfl_final_expires_a_day_after_completion: ("nfl", false),
    premier_league_final_expires_a_day_after_completion: ("premier-league", false),
    college_football_final_expires_a_day_after_completion: ("ncaaf", false),
);

macro_rules! entries {
    ($($name:ident: ($league:literal, $tab:literal)),+ $(,)?) => {$ (
        #[test]
        fn $name() {
            fn here() {}
            check(std::any::type_name_of_val(&here), $league, true, Some($tab));
        }
    )+};
}

entries!(
    nba_entry_focuses_the_kept_final: ("nba", "NBA"),
    nfl_entry_focuses_the_kept_final: ("nfl", "NFL"),
    college_football_entry_focuses_the_kept_final: ("ncaaf", "College football"),
    premier_league_entry_focuses_the_kept_final: ("premier-league", "Premier League"),
);
