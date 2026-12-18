//! The focused Live games card on a synthetic Premier League matchday.

use std::time::{Duration, UNIX_EPOCH};

use iptv_app::{PremierLeagueScenario, generated_premier_league_lineup, premier_league_team_key};
use iptv_library::inspection::SportsPreference;
use iptv_providers::SecretUrl;
use iptv_settings::{Settings, Value, keys};
use iptv_store_sqlite::GuideSource;
use nsh_core::{Size, platform::Idiom, prelude::px};
use serde_json::json;

use crate::{
    Headless,
    browse_fixture::open_rail_item,
    isolated::{Home, open_database},
    personalization::{Fixture, launch_playlist, step},
    sports_playback::{DELAY, WAIT, streams, wait_open},
    sports_ui::{wait_panel_title, wait_text},
    support::Server,
};

const MAIN: &str = "Thornwick United – Calderby Rovers";
const CANDIDATE: &str = "Dunmoor Forest – Northaven City";
const FINISHED: &str = "Abbotsleigh – Kestrel Park Rangers";
const WATCH_LIVE: &str = "id:sports-start-over >> role:button[Watch live]";
const WATCH_REPLAY: &str = "id:sports-start-over >> role:button[Watch from kick-off]";

fn isolated(test: &str, scenario: PremierLeagueScenario) -> Option<Home> {
    crate::isolated::run_with_env(
        test,
        &[
            ("PATINA_SPORTS_HUB", "1"),
            ("PATINA_TEST_SPORTS_FIXTURES", scenario.fixture_name()),
            ("IPTV_TEST_USE_ENGINE_WALL_CLOCK", "1"),
            ("TZ", "UTC0"),
            ("IPTV_TEST_UTC_OFFSET_MINUTES", "0"),
        ],
    )
}

fn launch_matchday(
    home: Home,
    scenario: PremierLeagueScenario,
    follow: &str,
) -> (Fixture, i64, Server) {
    launch_with_guide(home, scenario, follow, |guide, _| guide)
}

fn launch_with_guide(
    home: Home,
    scenario: PremierLeagueScenario,
    follow: &str,
    edit_guide: impl FnOnce(String, i64) -> String,
) -> (Fixture, i64, Server) {
    const DAY: i64 = 86_400;
    // Guide evidence is committed on real time, before the app's fixture clock.
    let earliest = crate::support::now() + 300;
    let slot = earliest.div_euclid(DAY) * DAY + 15 * 3600 + 50 * 60;
    let now = slot + if slot < earliest { DAY } else { 0 };
    let server = streams();
    let (playlist, guide) = generated_premier_league_lineup(scenario, now, |channel| {
        server.url(&format!("/a.m3u8?channel={channel}"))
    });
    let guide_path = home.path().join("pl.xml");
    std::fs::write(&guide_path, edit_guide(guide, now)).unwrap();
    let mut settings = Settings::new();
    for (key, value) in [
        (keys::SPORTS_ENABLED.as_str(), Value::Bool(true)),
        (keys::SPORTS_ESPN_FIXTURES.as_str(), Value::Bool(true)),
        ("general.resume_last_channel", Value::Bool(false)),
        ("guide.autoplay", Value::Bool(false)),
        ("guide.switch_delay", Value::ms(DELAY.as_millis() as i64)),
        ("epg.update", Value::choice("on_request")),
    ] {
        settings.set(key, value).unwrap();
    }
    let fixture = launch_playlist(
        home,
        settings,
        &playlist,
        |path, source| {
            let mut store = open_database(path).unwrap();
            store
                .set_guide_sources(
                    source,
                    &[GuideSource {
                        feed: iptv_epg::FeedId(409),
                        provider_index: None,
                        url: SecretUrl::new(guide_path.to_string_lossy()),
                        name: Some("Generated Premier League guide".into()),
                        enabled: true,
                        shift_minutes: 0,
                    }],
                )
                .unwrap();
            let team = premier_league_team_key(follow).expect("the fictional home club");
            store
                .set_sports_follow(&SportsPreference::Team(team.0), true)
                .unwrap();
        },
        |config| {
            config.environment.idiom = Idiom::Tv;
            config.clock =
                nsh_core::time::Clock::manual(UNIX_EPOCH + Duration::from_secs(now as u64));
        },
        |_| {},
    );
    (fixture, now, server)
}

#[test]
fn premier_league_strip_keeps_both_teams_in_home_first_order() {
    fn here() {}
    let scenario = PremierLeagueScenario::Matchday;
    let Some(home) = isolated(std::any::type_name_of_val(&here), scenario) else {
        return;
    };
    let (mut fixture, _, _server) = launch_with_guide(home, scenario, "THU", |guide, _| {
        // A league-only candidate could otherwise be offered for the unlisted match.
        guide.replace(
            "<title>Live Premier League Football</title><category>Premier League</category>",
            "<title>Generated Afternoon Bulletin</title><category>News</category>",
        )
    });
    let app = &mut fixture.app;
    step(app.wait_for_within("text:Generated Evening News", WAIT));

    open_rail_item(app, "Sports hub");
    wait_text(
        app,
        "sports-focused-event",
        "Thornwick United – Calderby Rovers",
    );
    step(app.set_viewport(Size::new(px(580.0), px(2200.0))));
    step(app.press("id:sports-agenda-groups >> role:tab[Premier League]"));
    step(app.wait_for(
        "id:sports-agenda-events >> role:button[Riverhall Borough – Barrowfen Mariners]",
    ));
    step(app.press(
        "id:sports-agenda-events >> role:button[More options for Thornwick United – Calderby Rovers]",
    ));
    wait_panel_title(app, "Thornwick United – Calderby Rovers");
    let before = iptv_app::player_opens(0);
    step(app.press("id:menu-panel >> role:menuitem[/^Pinnacle Network/]"));
    step(app.run_for(DELAY));
    wait_open(app, before);
    step(app.wait_for_gone("id:sports-screen", WAIT));
    step(app.set_viewport(Size::new(px(1920.0), px(1080.0))));
    wait_text(
        app,
        "player-banner-game",
        "Thornwick United – Calderby Rovers",
    );

    step(app.press_key("enter"));
    step(app.wait_for("id:play-bar-live-games >> text:Live games"));
    step(app.press("id:play-bar-live-games"));
    let tile = "id:recent-strip >> label:/^Thornwick United versus Calderby Rovers,.*Playing$/";
    step(app.wait_for(tile));
    let full = "Live games, then recently watched · 1 more live match isn't on your channels";
    wait_text(app, "recent-strip-games-summary", full);
    step(app.set_viewport(Size::new(px(500.0), px(900.0))));
    wait_text(
        app,
        "recent-strip-games-summary",
        "1 more match not on your channels",
    );
    step(app.set_viewport(Size::new(px(1920.0), px(1080.0))));
    step(app.press_key("left"));
    wait_text(app, "recent-strip-focused-channel", "Pinnacle Network");
    wait_text(app, "recent-strip-game-matchup", "THU · CAL");

    let before = iptv_app::player_opens(0);
    step(app.press("id:recent-strip >> label:/^Eastmere Athletic versus Wrenfield Wanderers,/"));
    wait_open(app, before);
    wait_text(
        app,
        "player-banner-game",
        "Eastmere Athletic – Wrenfield Wanderers",
    );
    step(app.wait_for("id:player-banner >> text:/Right: back to Thornwick United/"));
    let before = iptv_app::player_opens(0);
    step(app.press_key("right"));
    wait_open(app, before);
    wait_text(app, "player-banner-game", MAIN);
}

fn open_hub(app: &mut Headless, game: &str) {
    step(app.wait_for_within("text:Generated Evening News", WAIT));
    open_rail_item(app, "Sports hub");
    wait_text(app, "sports-focused-event", game);
}

fn league_agenda(app: &mut Headless) {
    step(app.set_viewport(Size::new(px(580.0), px(2200.0))));
    step(app.press("id:sports-agenda-groups >> role:tab[Premier League]"));
}

/// The first Back from a replay in full screen only dismisses the player
/// banner (the video still fills the window); the second Back leaves for
/// the hub. The banner going is the observable change between the two.
fn wait_for_banner_dismissed(app: &mut Headless) {
    step(app.wait_for_gone("id:player-banner", WAIT));
}

fn choose_game(app: &mut Headless, game: &str) {
    let selector = format!("id:sports-agenda-events >> role:button[{game}]");
    step(app.wait_for(&selector));
    step(app.press(&selector));
}

fn open_panel(app: &mut Headless, game: &str) {
    let selector = format!("id:sports-agenda-events >> role:button[More options for {game}]");
    step(app.wait_for(&selector));
    step(app.press(&selector));
    wait_panel_title(app, game);
}

#[test]
fn premier_league_next_masks_scores_separated_by_versus() {
    fn here() {}
    assert_next_title(
        std::any::type_name_of_val(&here),
        "Thornwick United 2 v 1 Calderby Rovers (FT)",
        false,
    );
}

#[test]
fn premier_league_next_masks_scores_in_highlights() {
    fn here() {}
    assert_next_title(
        std::any::type_name_of_val(&here),
        "Thornwick United 2 Calderby Rovers 1 Highlights",
        false,
    );
}

#[test]
fn premier_league_next_keeps_ordinary_programmes_about_drawing() {
    fn here() {}
    assert_next_title(
        std::any::type_name_of_val(&here),
        "How to Draw Animals",
        true,
    );
}

#[test]
fn premier_league_next_keeps_the_team_preview() {
    fn here() {}
    assert_next_title(
        std::any::type_name_of_val(&here),
        "Thornwick United Preview",
        true,
    );
}

fn assert_next_title(test: &str, title: &str, visible: bool) {
    let scenario = PremierLeagueScenario::Matchday;
    let Some(home) = isolated(test, scenario) else {
        return;
    };
    let (mut fixture, _, _server) = launch_with_guide(home, scenario, "THU", |mut guide, now| {
        let end = scenario.kickoff(now) + 120 * 60;
        let start = iptv_epg::format_xmltv_time(end);
        let stop = iptv_epg::format_xmltv_time(end + 60 * 60);
        guide.insert_str(
            guide.len() - "</tv>".len(),
            &format!(
                "<programme channel=\"pinnacle\" start=\"{start}\" stop=\"{stop}\">\
                 <title>{title}</title></programme>"
            ),
        );
        guide
    });
    let app = &mut fixture.app;
    open_hub(app, MAIN);
    league_agenda(app);
    open_panel(app, MAIN);
    let before = iptv_app::player_opens(0);
    step(app.press("id:menu-panel >> role:menuitem[/^Pinnacle Network/]"));
    step(app.run_for(DELAY));
    wait_open(app, before);
    step(app.wait_for_gone("id:sports-screen", WAIT));
    step(app.set_viewport(Size::new(px(1920.0), px(1080.0))));
    wait_text(app, "player-banner-game", MAIN);
    assert_eq!(
        super::sports_watch::next_title_on_player_surfaces(app, MAIN, title),
        [visible; 4],
        "{title:?} in card text, card accessibility, bar text and bar accessibility",
    );
}

#[test]
fn premier_league_live_question_defaults_to_live_and_keeps_replay_one_left_away() {
    fn here() {}
    let scenario = PremierLeagueScenario::Matchday;
    let Some(home) = isolated(std::any::type_name_of_val(&here), scenario) else {
        return;
    };
    let (mut fixture, now, _server) = launch_matchday(home, scenario, "THU");
    let app = &mut fixture.app;
    let sources = crate::tv_shared_controls::record_players(app);
    open_hub(app, MAIN);
    wait_text(app, "sports-ok-hint", "OK: watch live or from kick-off");
    league_agenda(app);
    step(app.wait_for(
        "id:sports-agenda-events >> role:button[Riverhall Borough – Barrowfen Mariners]",
    ));

    let before = iptv_app::player_opens(0);
    choose_game(app, MAIN);
    step(app.wait_for(WATCH_LIVE));
    assert!(
        app.screen()
            .accessibility_state(WATCH_LIVE)
            .unwrap()
            .selected
    );
    step(app.press_key("left"));
    assert!(
        app.screen()
            .accessibility_state(WATCH_REPLAY)
            .unwrap()
            .selected
    );
    step(app.press_key("enter"));
    step(app.wait_for_gone("id:sports-start-over", WAIT));
    step(app.run_for(Duration::from_secs(1)));
    wait_open(app, before);
    step(app.wait_for_gone("id:sports-screen", WAIT));
    let banner =
        format!("id:player-banner >> text:Watching from kick-off · {MAIN} · scores hidden");
    step(app.wait_for(&banner));
    let utc = format!("utc={}", scenario.kickoff(now));
    let published = sources.wait(app, "archive reaches the player", WAIT, |fact| {
        !fact.sources.is_empty()
    });
    assert!(
        published.sources.last().unwrap().contains(&utc),
        "{:?}",
        published.sources
    );

    crate::cov_data_player::send(app, "state", json!({"state": "ended"}));
    step(app.wait_for("text:The replay has ended"));
    assert!(
        !app.screen()
            .matches("text:Next (⏭) returns to live.")
            .unwrap()
    );
    assert_eq!(iptv_app::player_opens(0), before + 1);
}

#[test]
fn premier_league_replay_after_kickoff_labels_the_programme_start() {
    fn here() {}
    let scenario = PremierLeagueScenario::Matchday;
    let Some(home) = isolated(std::any::type_name_of_val(&here), scenario) else {
        return;
    };
    let (mut fixture, now, _server) = launch_with_guide(home, scenario, "THU", |guide, now| {
        let kickoff = scenario.kickoff(now);
        let prefix = "<programme channel=\"crown-main\" start=\"";
        let early = iptv_epg::format_xmltv_time(kickoff - 3600);
        let late = iptv_epg::format_xmltv_time(kickoff + 5 * 60);
        let original = format!("{prefix}{early}");
        assert!(guide.contains(&original));
        guide.replacen(&original, &format!("{prefix}{late}"), 1)
    });
    let app = &mut fixture.app;
    let sources = crate::tv_shared_controls::record_players(app);
    open_hub(app, MAIN);
    league_agenda(app);
    step(app.wait_for(
        "id:sports-agenda-events >> role:button[Riverhall Borough – Barrowfen Mariners]",
    ));
    open_panel(app, MAIN);
    let before = iptv_app::player_opens(0);
    step(app.press("id:menu-panel >> role:menuitem[/^Start from beginning/]"));
    wait_open(app, before);
    let utc = format!("utc={}", scenario.kickoff(now) + 5 * 60);
    sources.wait(
        app,
        "archive opens at the later programme start",
        WAIT,
        |fact| {
            fact.sources
                .last()
                .is_some_and(|source| source.contains(&utc))
        },
    );
    step(app.wait_for(&format!(
        "id:player-banner >> text:Watching from the start · {MAIN} · scores hidden"
    )));
}

#[test]
fn premier_league_first_ten_minutes_and_no_archive_both_preview_first() {
    fn here() {}
    let scenario = PremierLeagueScenario::Playing;
    let Some(home) = isolated(std::any::type_name_of_val(&here), scenario) else {
        return;
    };
    let game = "Riverhall Borough – Barrowfen Mariners";
    let (mut fixture, _, _server) = launch_matchday(home, scenario, "THU");
    let app = &mut fixture.app;
    open_hub(app, MAIN);
    league_agenda(app);
    let before = iptv_app::player_opens(0);
    // A game's channel evidence arrives with the analysis read: until then
    // every card says "Not on your channels" and OK opens its panel instead
    // of playing it (a slow store shows the placeholder for long).
    step(app.wait_for_gone("id:sports-agenda-events >> text:Not on your channels", WAIT));
    choose_game(app, game);
    step(app.run_for(DELAY));
    wait_open(app, before);
    assert!(app.screen().matches("id:sports-screen").unwrap());
    assert!(!app.screen().matches("id:sports-start-over").unwrap());
    choose_game(app, game);
    step(app.wait_for_gone("id:sports-screen", WAIT));
    step(app.back());
    step(app.back());
    step(app.wait_for("id:sports-agenda-events"));

    league_agenda(app);
    let no_replay = "Eastmere Athletic – Wrenfield Wanderers";
    let before = iptv_app::player_opens(0);
    step(app.press(&format!(
        "id:sports-agenda-events >> role:button[{no_replay}]"
    )));
    step(app.run_for(DELAY));
    wait_open(app, before);
    assert!(app.screen().matches("id:sports-screen").unwrap());
    assert!(!app.screen().matches("id:sports-start-over").unwrap());
}

#[test]
fn premier_league_candidates_explain_the_guess_and_exhaust_into_the_guide() {
    fn here() {}
    let scenario = PremierLeagueScenario::Matchday;
    let Some(home) = isolated(std::any::type_name_of_val(&here), scenario) else {
        return;
    };
    let (mut fixture, _, _server) = launch_matchday(home, scenario, "THU");
    let app = &mut fixture.app;
    open_hub(app, MAIN);
    league_agenda(app);
    step(app.wait_for(
        "id:sports-agenda-events >> text:Not sure which channel · 2 might be showing it",
    ));
    let before = iptv_app::player_opens(0);
    choose_game(app, CANDIDATE);
    wait_panel_title(app, CANDIDATE);
    step(app.wait_for("id:menu-panel >> text:Not sure which channel. These might be showing it"));
    assert_eq!(iptv_app::player_opens(0), before);
    let candidate = "id:menu-panel >> role:menuitem[/^Harbor Sports/]";
    let first = "id:menu-panel >> role:menuitem[/^(Harbor Sports|Matchday Extra 2)/] >> nth=0";
    step(app.wait_for(first));
    // The agenda opens the panel by touch. The first remote key uses its
    // logical focus, which only becomes visible when key hints are shown.
    if app.screen().id(first).unwrap() != app.screen().id(candidate).unwrap() {
        step(app.press_key("down"));
        assert!(
            app.screen()
                .accessibility_state(candidate)
                .unwrap()
                .selected
        );
    }
    step(app.press_key("enter"));
    wait_open(app, before);
    step(app.wait_for("id:game-check >> text:/The guide lists this match from.*before kick-off/"));
    step(app.wait_for(
        "id:game-check >> text:Yes saves this channel for this match on this TV. You can undo it.",
    ));
    step(app.wait_for("id:game-check-no >> text:No, try Matchday Extra 2"));
    step(app.press_key("enter"));
    wait_text(
        app,
        "game-unverified-tag",
        "Harbor Sports · Not verified · Is this Dunmoor Forest – Northaven City?",
    );

    step(app.press_key("enter"));
    wait_text(app, "player-banner-hint", "OK: Is this the match?");
    step(app.press_key("enter"));
    step(app.wait_for("id:game-check"));
    let before = iptv_app::player_opens(0);
    step(app.press("id:game-check-no"));
    wait_open(app, before);
    step(app.wait_for("id:game-check >> text:/guide says only.*Live Premier League Football/"));
    step(app.press("id:game-check-no"));
    step(app.wait_for(
        "id:menu-panel >> text:None of the channels showing Premier League is showing this match. Your provider may not carry it.",
    ));
    step(app.wait_for("id:menu-panel >> role:menuitem[Live games]"));
    step(app.set_environment("a portrait tablet", |environment| {
        environment.idiom = Idiom::Pad;
        environment.os = nsh_core::platform::Os::Android;
    }));
    step(app.set_viewport(Size::new(px(600.0), px(1000.0))));
    step(app.press("id:menu-panel >> role:menuitem[/^Look for it/]"));
    step(app.wait_for("id:guide-game-title"));
    let header = app
        .screen()
        .layout_nodes()
        .into_iter()
        .find(|node| node.test_id.as_deref() == Some("guide-game-title"))
        .expect("the kept-match guide header");
    step(app.press("id:guide-corner-back >> role:button"));
    step(app.wait_for_gone("id:guide-game-title", WAIT));
    step(app.wait_for("id:sports-agenda-events"));
    wait_panel_title(app, CANDIDATE);
    step(app.wait_outside("the rejected feed closes", WAIT, || {
        !iptv_app::player_has_source(0)
    }));
    let words = header.text.expect("header text").text;
    assert!(
        words.text.contains("3:50 PM"),
        "the live guide looks for the match now, got {:?}",
        words.text
    );
    assert!(words.text.contains("Back: return to the match"));
    assert!(words.max_lines > 1, "the Back hint needs room to wrap");
}

#[test]
fn premier_league_kept_guide_opens_at_a_later_kickoff_and_returns_with_back() {
    fn here() {}
    let scenario = PremierLeagueScenario::Matchday;
    let Some(home) = isolated(std::any::type_name_of_val(&here), scenario) else {
        return;
    };
    let game = "Saltmarsh Town – Thornwick City";
    let (mut fixture, _, _server) = launch_with_guide(home, scenario, "THU", |_, now| {
        // The schedule ends before kickoff. Even the empty guide opens
        // on the later match's time, past the end of its guide data.
        let start = iptv_epg::format_xmltv_time(now - 60 * 60);
        let stop = iptv_epg::format_xmltv_time(now + 10 * 60);
        format!(
            "<tv><channel id=\"pl-0\"><display-name>Local A</display-name></channel>\
                 <programme channel=\"pl-0\" start=\"{start}\" stop=\"{stop}\">\
                 <title>Generated Evening News</title><category>News</category></programme></tv>"
        )
    });
    let app = &mut fixture.app;
    open_hub(app, MAIN);
    league_agenda(app);
    open_panel(app, game);
    step(app.press("id:menu-panel >> role:menuitem[/^Look for it.*5:30 PM/]"));
    wait_text(
        app,
        "guide-game-title",
        "Looking for Saltmarsh Town – Thornwick City · kick-off 5:30 PM · Back: return to the match",
    );
    wait_text(app, "guide-game-notice", "No sports listings at 5:30 PM.");
    step(app.wait_for("id:guide-ui >> text:6:30 PM"));
    step(app.back());
    step(app.wait_for_gone("id:guide-game-title", WAIT));
    step(app.wait_for("id:sports-agenda-events"));
    wait_panel_title(app, game);
}

#[test]
fn premier_league_final_panel_reveals_the_draw_once_and_plays_an_archive() {
    fn here() {}
    let scenario = PremierLeagueScenario::Playing;
    let Some(home) = isolated(std::any::type_name_of_val(&here), scenario) else {
        return;
    };
    let (mut fixture, _, _server) = launch_matchday(home, scenario, "THU");
    let app = &mut fixture.app;
    open_hub(app, MAIN);
    league_agenda(app);
    open_panel(app, FINISHED);
    wait_text(app, "menu-game-state", "Full time");
    let score = "id:menu-panel >> text:Abbotsleigh 1 – 1 Kestrel Park Rangers";
    assert!(!app.screen().matches(score).unwrap());
    assert!(!app.screen().matches("id:menu-panel >> text:Draw").unwrap());
    step(app.press("id:menu-panel >> role:menuitem[/^Show the score/]"));
    step(app.wait_for(score));
    for (idiom, viewport) in [
        (Idiom::Tv, Size::new(px(960.0), px(540.0))),
        (Idiom::Pad, Size::new(px(580.0), px(900.0))),
    ] {
        step(app.set_viewport(viewport));
        for font_scale in [1.0, 1.3] {
            step(app.set_environment("score layout", |env| {
                env.idiom = idiom;
                env.font_scale = font_scale;
            }));
            let screen = app.screen();
            let id = screen.id("id:menu-game-score").unwrap();
            let line = screen
                .layout_nodes()
                .into_iter()
                .find(|node| node.id == id)
                .unwrap()
                .text
                .unwrap();
            assert_eq!(line.text.max_lines, 0, "{idiom:?} {font_scale}");
            let score = screen.layout("id:menu-game-score").unwrap().unwrap();
            let viewport = screen.layout("id:menu-scroll-viewport").unwrap().unwrap();
            assert!(!score.hidden && !score.clipped, "{idiom:?} {font_scale}");
            assert!(
                score.bounds.origin.y + score.bounds.size.height <= viewport.bounds.origin.y,
                "{idiom:?} {font_scale}"
            );
        }
    }
    step(app.set_environment("restore TV text scale", |env| {
        env.idiom = Idiom::Tv;
        env.font_scale = 1.0;
    }));
    step(app.set_viewport(Size::new(px(580.0), px(2200.0))));
    step(app.press("id:menu-panel >> role:menuitem[/^Hide the score/]"));
    step(app.wait_for_gone(score, WAIT));
    step(app.press("id:menu-panel >> role:menuitem[/^Show the score/]"));
    step(app.wait_for(score));
    let before = iptv_app::player_opens(0);
    step(app.press("id:menu-panel >> role:menuitem[/^Watch from kick-off/]"));
    wait_open(app, before);
    step(app.wait_for("id:player-banner >> text:/Watching from kick-off.*scores hidden/"));
    assert!(
        !app.screen()
            .matches("text:Abbotsleigh 1 – 1 Kestrel Park Rangers")
            .unwrap()
    );
    step(app.back());
    // The first Back dismisses the banner; the second leaves full screen.
    wait_for_banner_dismissed(app);
    step(app.back());
    step(app.wait_for("id:sports-agenda-events"));
    league_agenda(app);
    open_panel(app, FINISHED);
    assert!(!app.screen().matches(score).unwrap());
}

#[test]
fn premier_league_final_focuses_the_archive_despite_an_overrunning_linear_listing() {
    fn here() {}
    let scenario = PremierLeagueScenario::Playing;
    let Some(home) = isolated(std::any::type_name_of_val(&here), scenario) else {
        return;
    };
    let game = "Fenwick & Holme Albion – Saltmarsh Town";
    let (mut fixture, now, _server) = launch_with_guide(home, scenario, "FHA", |guide, now| {
        let slot = scenario.kickoff(now);
        let kickoff = iptv_epg::format_xmltv_time(slot - 150 * 60);
        let early = iptv_epg::format_xmltv_time(slot - 225 * 60);
        let archive = format!("<programme channel=\"meridian-3\" start=\"{early}\"");
        assert!(
            guide.contains(&archive),
            "the synthetic archive listing changed"
        );
        let matchup = "Premier League: Fenwick &amp; Holme Albion v Saltmarsh Town";
        let guide = guide
            .replace(
                &archive,
                &format!("<programme channel=\"meridian-3\" start=\"{kickoff}\""),
            )
            .replace(matchup, "Live Premier League Football");
        let stop = iptv_epg::format_xmltv_time(now + 25 * 60);
        let linear = format!(
            "<programme channel=\"extra-4\" start=\"{kickoff}\" stop=\"{stop}\">\
             <title>{matchup}</title><category>Premier League</category><live/></programme>"
        );
        guide.replace("</tv>", &format!("{linear}</tv>"))
    });
    let app = &mut fixture.app;
    open_hub(app, game);
    let until = scenario.kickoff(now) - 150 * 60 + 2 * 86_400;
    let style = iptv_presentation::clock::Style::new(
        iptv_presentation::i18n::resolve("en-US", None),
        iptv_presentation::clock::HourCycle::H12,
    );
    let date = iptv_presentation::clock::date(until, 0, style);
    let deadline = format!("Replay until {date}, 12:30 PM");
    let header_line = format!("Meridian Sport 3 · {deadline} · Not verified");
    step(app.wait_until(
        "the replay deadline reaches the wide header",
        WAIT,
        |screen| {
            screen.layout_nodes().iter().any(|node| {
                !node.hidden
                    && node.test_id.as_deref() == Some("sports-watch-state")
                    && node
                        .text
                        .as_ref()
                        .is_some_and(|text| text.text.text.contains(&deadline))
            })
        },
    ));
    let shown = app
        .screen()
        .layout_nodes()
        .into_iter()
        .find(|node| !node.hidden && node.test_id.as_deref() == Some("sports-watch-state"))
        .and_then(|node| node.text.map(|text| text.text.text.clone()));
    assert_eq!(shown.as_deref(), Some(header_line.as_str()));
    wait_text(app, "sports-ok-hint", "OK: see the replay");
    step(app.press(
        "id:sports-team-row >> nth=0 >> role:button[/^Fenwick & Holme Albion – Saltmarsh Town/]",
    ));
    let timeline = format!("id:sports-team-row >> role:cell[/^Fenwick.*Full time.*{deadline}/]");
    step(app.wait_for(&timeline));
    step(app.press_key("enter"));
    wait_panel_title(app, game);
    let replay =
        "id:menu-panel >> role:menuitem[/^Watch from kick-off on Meridian Sport 3.*Not verified/]";
    step(app.wait_until("the replay is focused", WAIT, |screen| {
        screen
            .accessibility_state(replay)
            .is_ok_and(|state| state.selected)
    }));
    assert!(
        !app.screen()
            .matches("id:menu-panel >> text:No replay kept")
            .unwrap()
    );
    assert!(
        !app.screen()
            .matches("id:menu-panel >> role:menuitem[/^Watch live/]")
            .unwrap()
    );
    step(app.back());
    step(app.wait_for_gone(replay, WAIT));
    step(app.set_viewport(Size::new(px(580.0), px(2200.0))));
    step(app.wait_for(&format!(
        "id:sports-agenda-events >> role:button[{game}] >> text:Full time · {deadline}"
    )));
}

#[test]
fn premier_league_cup_listing_preserves_uncertainty_about_the_next_league_match() {
    fn here() {}
    let scenario = PremierLeagueScenario::BreakPartialMissing;
    let Some(home) = isolated(std::any::type_name_of_val(&here), scenario) else {
        return;
    };
    let (mut fixture, _, _server) = launch_with_guide(home, scenario, "THU", |guide, now| {
        let start = iptv_epg::format_xmltv_time(now - 30 * 60);
        let stop = iptv_epg::format_xmltv_time(now + 90 * 60);
        let cup = format!(
            "<programme channel=\"meridian-3\" start=\"{start}\" stop=\"{stop}\">\
             <title>FA Cup: Thornwick United v Pennyford Town</title>\
             <category>FA Cup</category><live/></programme>"
        );
        guide.replace("</tv>", &format!("{cup}</tv>"))
    });
    let app = &mut fixture.app;
    open_hub(app, "Thornwick United");
    step(app.press("id:sports-groups >> role:tab[Premier League]"));
    step(app.wait_for("role:cell[/Thornwick City.*Saltmarsh Town/]"));
    let cup = "id:sports-club-cup";
    step(app.wait_for(cup));
    let words = "Fixture coverage is incomplete or out of date";
    let row = "id:sports-absence";
    let result = app.wait_for_within(&format!("{row} >> text:{words}"), WAIT);
    assert!(
        result.is_ok(),
        "expected {words:?} alongside the cup action in the timeline, got {:?}",
        app.screen().accessibility(Some(row))
    );
    step(app.press(row));
    wait_panel_title(app, "Thornwick United");
    let panel = format!("id:menu-panel >> text:{words}");
    step(app.wait_for(&panel));
    step(app.back());
    step(app.wait_for_gone(&panel, WAIT));
    wait_text(app, "sports-focused-event", "Thornwick United");
    wait_text(app, "sports-event-time", words);

    step(app.set_environment("portrait touch", |env| env.idiom = Idiom::Pad));
    step(app.set_viewport(Size::new(px(540.0), px(880.0))));
    step(app.wait_for(&format!("id:sports-agenda-absence >> text:{words}")));
    step(app.wait_for(&format!("id:sports-agenda-events >> {cup}")));
}

#[test]
fn premier_league_finished_candidate_plays_its_archive_without_quoting_the_guide() {
    fn here() {}
    let scenario = PremierLeagueScenario::Playing;
    let Some(home) = isolated(std::any::type_name_of_val(&here), scenario) else {
        return;
    };
    let game = "Fenwick & Holme Albion – Saltmarsh Town";
    let (mut fixture, now, _server) = launch_matchday(home, scenario, "THU");
    let app = &mut fixture.app;
    let sources = crate::tv_shared_controls::record_players(app);
    open_hub(app, MAIN);
    league_agenda(app);
    step(app.wait_for(
        "id:sports-agenda-events >> text:Not sure which channel · 1 might be showing it",
    ));
    open_panel(app, game);
    let replay = "id:menu-panel >> role:menuitem[/^Watch from kick-off on Meridian Sport 3/]";
    step(app.wait_for(replay));
    assert!(
        !app.screen()
            .matches("id:menu-panel >> text:/Guide says/")
            .unwrap()
    );
    step(app.press("id:menu-panel >> role:menuitem[/^Show the score/]"));
    step(app.wait_for("id:menu-panel >> text:Score not available"));
    let before = iptv_app::player_opens(0);
    step(app.press("id:menu-panel >> role:menuitem[/^Watch from kick-off on Meridian Sport 3/]"));
    wait_open(app, before);
    step(app.wait_for("id:game-check"));
    let utc = format!("utc={}", scenario.kickoff(now) - 150 * 60);
    let published = sources.wait(app, "candidate archive reaches the player", WAIT, |fact| {
        !fact.sources.is_empty()
    });
    assert!(
        published.sources.last().unwrap().contains(&utc),
        "{:?}",
        published.sources
    );
    step(app.press("id:game-check-later"));
    step(app.wait_for_gone("id:game-check", WAIT));
    step(app.press_key("enter"));
    wait_text(app, "player-banner-hint", "OK: Is this the match?");
    step(app.press_key("enter"));
    step(app.wait_for("id:game-check-later"));
}

#[test]
fn premier_league_yes_confirms_the_channel_until_its_panel_answer_is_forgotten() {
    fn here() {}
    let scenario = PremierLeagueScenario::Matchday;
    let Some(home) = isolated(std::any::type_name_of_val(&here), scenario) else {
        return;
    };
    let (mut fixture, _, _server) = launch_matchday(home, scenario, "THU");
    let app = &mut fixture.app;
    open_hub(app, MAIN);
    league_agenda(app);
    step(app.wait_for(
        "id:sports-agenda-events >> text:Not sure which channel · 2 might be showing it",
    ));
    choose_game(app, CANDIDATE);
    let before = iptv_app::player_opens(0);
    step(app.press("id:menu-panel >> role:menuitem[/^Harbor Sports/]"));
    wait_open(app, before);
    step(app.wait_for("id:game-check-yes"));
    step(app.press("id:game-check-yes"));
    step(app.wait_for(
        "id:app-notice >> text:/^Saved on this TV:.*Hold OK on the channel to forget it/",
    ));
    step(app.set_viewport(Size::new(px(1920.0), px(1080.0))));
    step(app.press_key("i"));
    step(app.wait_for("id:player-card"));
    step(app.press_key("i"));
    wait_panel_title(app, CANDIDATE);
    let confirmed = "id:menu-panel >> role:menuitem[/^Harbor Sports.*Confirmed by you$/]";
    step(app.wait_for(confirmed));
    step(app.back());
    step(app.wait_for_gone(confirmed, WAIT));
    return_to_hub_from_live_games(app);
    wait_text(app, "sports-focused-event", CANDIDATE);
    wait_text(
        app,
        "sports-watch-state",
        "Harbor Sports · Confirmed by you",
    );
    let confirmed_cell = "role:cell[/Dunmoor Forest.*Confirmed by you/]";
    step(app.wait_for(confirmed_cell));
    step(app.wait_for("id:sports-game >> text:Confirmed by you"));
    league_agenda(app);
    let confirmed_card = "id:sports-agenda-event >> text:Confirmed by you";
    step(app.wait_for(confirmed_card));

    open_panel(app, CANDIDATE);
    step(app.long_press(confirmed));
    step(app.press("id:menu-panel >> role:menuitem[Forget my answer]"));
    step(app.wait_for("id:menu-panel >> role:menuitem[/^Harbor Sports.*Not verified$/]"));
    step(app.back());
    step(app.wait_for_gone(confirmed_card, WAIT));
    step(app.wait_for("id:sports-agenda-event >> text:/Not sure which channel/"));
    step(app.set_viewport(Size::new(px(1920.0), px(1080.0))));
    wait_text(app, "sports-focused-event", CANDIDATE);
    step(app.wait_for_gone(confirmed_cell, WAIT));
    let header_is_unverified = app.wait_until("unverified hub header", WAIT, |screen| {
        screen.layout_nodes().iter().any(|node| {
            node.test_id.as_deref() == Some("sports-watch-state")
                && node
                    .text
                    .as_ref()
                    .is_some_and(|text| text.text.text.contains("Not sure which channel"))
        })
    });
    assert!(
        header_is_unverified.is_ok(),
        "header after forgetting: {:?}",
        app.screen().layout_nodes().into_iter().find_map(|node| {
            (node.test_id.as_deref() == Some("sports-watch-state"))
                .then(|| node.text.map(|text| text.text.text.clone()))
                .flatten()
        }),
    );
}

#[test]
fn premier_league_failure_card_tries_another_verified_channel() {
    fn here() {}
    let scenario = PremierLeagueScenario::Matchday;
    let Some(home) = isolated(std::any::type_name_of_val(&here), scenario) else {
        return;
    };
    let (mut fixture, _, _server) = launch_matchday(home, scenario, "THU");
    let app = &mut fixture.app;
    open_hub(app, MAIN);
    league_agenda(app);
    step(app.wait_for(
        "id:sports-agenda-events >> role:button[Riverhall Borough – Barrowfen Mariners]",
    ));
    open_panel(app, MAIN);
    let before = iptv_app::player_opens(0);
    step(app.press("id:menu-panel >> role:menuitem[/^Pinnacle Network/]"));
    wait_open(app, before);
    wait_text(app, "player-banner-game", MAIN);
    crate::cov_data_player::send(app, "error", json!({"code": "ERROR_CODE_DECODING_FAILED"}));
    wait_text(app, "player-retry", "Try Crown Sports Main Event");
    let before = iptv_app::player_opens(0);
    step(app.press_key("enter"));
    wait_open(app, before);
    step(app.wait_for("id:player-banner >> text:/Crown Sports Main Event/"));
}

/// A reauthorization reopens the game the viewer chose. Another verified
/// channel is offered to "Try again" on the failure card, never taken by the
/// host asking to authorize the same stream again.
#[test]
fn premier_league_reauthorizing_a_failed_game_stays_on_its_channel() {
    fn here() {}
    let scenario = PremierLeagueScenario::Matchday;
    let Some(home) = isolated(std::any::type_name_of_val(&here), scenario) else {
        return;
    };
    let (mut fixture, _, _server) = launch_matchday(home, scenario, "THU");
    let app = &mut fixture.app;
    let main = crate::vod_library::player(app);
    let published = crate::recorded::Recorded::<Option<(u64, String)>>::default();
    let observed = published.clone();
    app.observe(move |_, batch| {
        for item in &batch.items {
            if let nsh_core::MountItem::ComponentProps { id, props } = item
                && *id == main
            {
                for (name, value) in props {
                    if name.as_ref() == "source"
                        && let Some(source) = value.as_ref()
                        && let Some(token) = source["token"].as_u64()
                        && let Some(url) = crate::support::upstream_source(source)["url"].as_str()
                    {
                        observed.record(|latest| *latest = Some((token, url.to_owned())));
                    }
                }
            }
        }
    });
    open_hub(app, MAIN);
    league_agenda(app);
    step(app.wait_for(
        "id:sports-agenda-events >> role:button[Riverhall Borough – Barrowfen Mariners]",
    ));
    open_panel(app, MAIN);
    let before = iptv_app::player_opens(0);
    step(app.press("id:menu-panel >> role:menuitem[/^Pinnacle Network/]"));
    wait_open(app, before);
    wait_text(app, "player-banner-game", MAIN);
    let (token, url) = published
        .wait(app, "the chosen channel published", WAIT, Option::is_some)
        .expect("a published source");
    crate::cov_data_player::send(app, "error", json!({"code": "ERROR_CODE_DECODING_FAILED"}));
    // The other verified channel is there to be taken.
    wait_text(app, "player-retry", "Try Crown Sports Main Event");

    crate::cov_data_player::send(app, "reauthorize", json!({"token": token, "allowed": true}));
    let (_, reopened) = published
        .wait(app, "the game reauthorized", WAIT, |latest| {
            latest.as_ref().is_some_and(|(next, _)| *next != token)
        })
        .expect("a republished source");
    assert_eq!(reopened, url, "reauthorization changed the channel");
}

// The screen's description is a separate field from an accessibility hint.
// Capture the latter by node so a different search result cannot satisfy it.
fn search_hints(
    app: &mut Headless,
) -> crate::recorded::Recorded<std::collections::HashMap<nsh_core::NodeId, String>> {
    let hints = crate::recorded::Recorded::<std::collections::HashMap<_, _>>::default();
    let seen = hints.clone();
    app.observe(move |_, batch| {
        for item in &batch.items {
            if let nsh_core::MountItem::ViewProps { id, props } = item
                && props.test_id.as_deref() == Some("search-result")
            {
                seen.record(|hints| {
                    hints.insert(
                        *id,
                        props
                            .accessibility
                            .hint
                            .as_deref()
                            .unwrap_or_default()
                            .to_owned(),
                    );
                });
            }
        }
    });
    hints
}

#[test]
fn premier_league_search_follows_show_scores() {
    fn here() {}
    let scenario = PremierLeagueScenario::Playing;
    let Some(home) = isolated(std::any::type_name_of_val(&here), scenario) else {
        return;
    };
    let (mut fixture, _, _server) = launch_matchday(home, scenario, "THU");
    let app = &mut fixture.app;
    open_hub(app, MAIN);
    step(app.press("role:button[Show scores]"));
    step(app.wait_for("role:button[Hide scores]"));
    // Back leaves this replay running in preview. A different game in
    // Search still follows the session preference.
    league_agenda(app);
    open_panel(app, MAIN);
    let before = iptv_app::player_opens(0);
    step(app.press("id:menu-panel >> role:menuitem[/^Watch from kick-off/]"));
    wait_open(app, before);
    step(app.wait_for("id:player-banner >> text:/Watching from kick-off.*scores hidden/"));
    step(app.back());
    // The first Back dismisses the banner; the second leaves full screen.
    wait_for_banner_dismissed(app);
    step(app.back());
    step(app.wait_for("id:sports-screen"));
    step(app.wait_for("role:button[Hide scores]"));
    let hints = search_hints(app);
    step(app.press("id:sports-screen >> role:button[Search]"));
    step(app.wait_for("id:search-field"));
    step(app.type_text("id:search-field", "Abbotsleigh"));
    let result = "id:search-screen >> role:button[Abbotsleigh – Kestrel Park Rangers]";
    // Advance only the input debounce. Wait for results with app time held.
    step(app.run_for(Duration::from_millis(200)));
    step(app.wait_for(&format!("{result} >> text:/^Premier League · Full time ·/")));
    assert!(
        app.screen()
            .matches(&format!("{result} >> text:/1–1/"))
            .unwrap()
    );
    let id = app.screen().id(result).unwrap();
    let seen = hints.wait(app, "finished fixture accessibility hint", WAIT, |hints| {
        hints
            .get(&id)
            .is_some_and(|hint| hint.contains("Full time"))
    });
    assert!(seen[&id].contains("1–1"));
}

// Owner rule (2026-12-14): a replay and Watch from kick-off keep scores hidden
// whatever Show scores says. Back returns to the hub with that replay in its
// preview, so the hub header and Search must hide its score while a different
// game keeps following the session preference.
#[test]
fn back_to_the_hub_and_search_keep_the_replayed_games_score_hidden() {
    fn here() {}
    let scenario = PremierLeagueScenario::Playing;
    let Some(home) = isolated(std::any::type_name_of_val(&here), scenario) else {
        return;
    };
    let (mut fixture, _, _server) = launch_matchday(home, scenario, "THU");
    let app = &mut fixture.app;
    open_hub(app, MAIN);
    step(app.press("role:button[Show scores]"));
    step(app.wait_for("role:button[Hide scores]"));
    league_agenda(app);
    // Control: with Show scores on, this hub shows the live score 1–0.
    step(app.wait_for("id:sports-screen >> text:/1–0/"));
    open_panel(app, MAIN);
    let before = iptv_app::player_opens(0);
    step(app.press("id:menu-panel >> role:menuitem[/^Watch from kick-off/]"));
    wait_open(app, before);
    step(app.wait_for("id:player-banner >> text:/Watching from kick-off.*scores hidden/"));
    step(app.back());
    // The first Back dismisses the banner; the second leaves full screen.
    wait_for_banner_dismissed(app);
    step(app.back());
    step(app.wait_for("id:sports-screen"));
    step(app.wait_for("role:button[Hide scores]"));
    // The hub focuses the replayed game: wait for its status line, then
    // require that the live score 1–0 is not part of it.
    step(app.wait_for("id:sports-screen >> text:/^Live · /"));
    assert!(
        !app.screen()
            .matches("id:sports-screen >> text:/1–0/")
            .unwrap(),
        "the hub header leaked the replayed game's score after Back"
    );
    // The replay still plays in the preview whichever game has focus. Its
    // caption is the channel's own name, which may carry a score, so it stays
    // generic after focus moves to another game.
    let replayed = format!("id:sports-agenda-events >> role:button[{MAIN}]");
    let focused = |app: &Headless| {
        app.screen()
            .accessibility_state(&replayed)
            .is_ok_and(|state| state.selected)
    };
    step(app.wait_for(&replayed));
    // The first key reveals the remote focus; the next moves it.
    for _ in 0..3 {
        if !focused(app) {
            break;
        }
        step(app.press_key("down"));
    }
    assert!(!focused(app), "focus stayed on the replayed game");
    step(app.wait_for("id:sports-preview >> text:Current preview"));
    let hints = search_hints(app);
    step(app.press("id:sports-screen >> role:button[Search]"));
    step(app.wait_for("id:search-field"));
    step(app.type_text("id:search-field", "Thornwick"));
    let result = format!("id:search-screen >> role:button[{MAIN}]");
    // Advance only the input debounce. Wait for results with app time held.
    step(app.run_for(Duration::from_millis(200)));
    step(app.wait_for(&format!("{result} >> text:/Premier League/")));
    assert!(
        !app.screen()
            .matches(&format!("{result} >> text:/1–0/"))
            .unwrap(),
        "Search leaked the replayed game's score"
    );
    let id = app.screen().id(&result).unwrap();
    let seen = hints.wait(app, "replayed fixture accessibility hint", WAIT, |hints| {
        hints.get(&id).is_some_and(|hint| !hint.is_empty())
    });
    assert!(
        !seen[&id].contains("1–0"),
        "Search hint leaked the replayed game's score"
    );
}

#[test]
fn premier_league_search_reads_full_time_on_a_finished_match() {
    fn here() {}
    let scenario = PremierLeagueScenario::Playing;
    let Some(home) = isolated(std::any::type_name_of_val(&here), scenario) else {
        return;
    };
    let (mut fixture, _, _server) = launch_with_guide(home, scenario, "THU", |guide, now| {
        let start = iptv_epg::format_xmltv_time(now - 1_800);
        let end = iptv_epg::format_xmltv_time(now + 3_600);
        guide.replace(
            "</tv>",
            &format!(
                "<channel id=\"pl-1\"><display-name>Generated Local 001</display-name></channel>\
                 <programme channel=\"pl-1\" start=\"{start}\" stop=\"{end}\">\
                 <title>Northport vs Lake City</title><category>NBA</category><live/>\
                 </programme></tv>"
            ),
        )
    });
    let app = &mut fixture.app;
    open_hub(app, MAIN);
    let hints = search_hints(app);
    step(app.press("id:sports-screen >> role:button[Search]"));
    step(app.wait_for("id:search-field"));
    step(app.type_text("id:search-field", "Abbotsleigh"));
    step(app.run_for(Duration::from_millis(200)));
    let result = "id:search-screen >> role:button[Abbotsleigh – Kestrel Park Rangers]";
    step(app.wait_for(&format!("{result} >> text:/^Premier League · Full time ·/")));
    assert!(
        !app.screen()
            .matches(&format!("{result} >> text:/1–1/"))
            .unwrap()
    );
    let id = app.screen().id(result).unwrap();
    let seen = hints.wait(app, "finished fixture accessibility hint", WAIT, |hints| {
        hints
            .get(&id)
            .is_some_and(|hint| hint.contains("Full time"))
    });
    assert!(!seen[&id].contains("1–1"));
    step(app.wait_for(
        "id:search-screen >> text:Open a fixture for match details and local watch options",
    ));

    step(app.press("id:search-screen >> role:button[Clear]"));
    step(app.type_text("id:search-field", "North"));
    step(app.run_for(Duration::from_millis(200)));
    step(app.wait_for("id:search-screen >> role:button[Northport – Lake City]"));
    step(app.wait_for("id:search-screen >> role:button[Dunmoor Forest – Northaven City]"));
    step(app.wait_for(
        "id:search-screen >> text:Open a fixture for game details and local watch options",
    ));
}

#[test]
fn the_hub_names_the_channel_playing_for_the_focused_match() {
    fn here() {}
    let scenario = PremierLeagueScenario::Matchday;
    let Some(home) = isolated(std::any::type_name_of_val(&here), scenario) else {
        return;
    };
    let (mut fixture, _, _server) = launch_matchday(home, scenario, "THU");
    let app = &mut fixture.app;
    open_hub(app, MAIN);
    wait_text(
        app,
        "sports-watch-state",
        "Crown Sports Main Event · On your channels",
    );
    league_agenda(app);
    open_panel(app, MAIN);
    let before = iptv_app::player_opens(0);
    step(app.press("id:menu-panel >> role:menuitem[/^Pinnacle Network/]"));
    step(app.run_for(DELAY));
    wait_open(app, before);
    step(app.wait_for_gone("id:sports-screen", WAIT));
    step(app.set_viewport(Size::new(px(1920.0), px(1080.0))));
    wait_text(app, "player-banner-game", MAIN);
    return_to_hub_from_live_games(app);
    wait_text(app, "sports-focused-event", MAIN);
    step(app.wait_for("id:sports-preview >> text:Preview · OK for full screen"));
    wait_text(
        app,
        "sports-watch-state",
        "Pinnacle Network · On your channels",
    );
}

fn return_to_hub_from_live_games(app: &mut Headless) {
    step(app.press_key("enter"));
    step(app.press("id:play-bar-live-games"));
    step(app.press("id:recent-strip-hub"));
}
