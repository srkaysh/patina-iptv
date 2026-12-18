//! Which feed of one live game each picker takes: OK on the game in the Sports
//! hub, the name on its tile in the Live games strip, and the channel that
//! tile plays. Every picker takes the hub's order (owner decision 2). Teams and
//! channels are synthetic.

use super::*;
use iptv_core::sports::{
    TeamKey,
    mappings::{Item, Priority, Subject, Target},
};

/// The game on two verified feeds, Local A and Local B.
fn two_feeds(now: i64) -> String {
    let now = now.div_euclid(60) * 60;
    let news = "<title>Generated live</title><category>News</category>";
    let game = format!("<title>{FEEDS_GUIDE_TITLE}</title><category>NBA</category><live/>");
    let xml = two_live_games(now, true);
    assert!(xml.contains(news), "the generated guide changed");
    xml.replace(news, &game)
}

const FEEDS_GUIDE_TITLE: &str = "Northport vs Lake City";
const FEEDS: [&str; 2] = ["Local A", "Local B"];
/// The verified channel of the current game beside two unverified feeds.
const FEEDS_OTHER: &str = "Local B";

/// A feed by its place in the hub's order. With no favorite and no plays, the
/// channel number decides, and the playlist numbers Local A before Local B.
/// Channel ids cannot stand in for that order: they are hashes that cover the
/// mock server's port, so how two of them sort differs per run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Feed {
    First,
    Second,
}

/// What the viewer chose about the second feed, written before the app starts.
#[derive(Clone, Copy)]
enum Choice {
    Nothing,
    /// The team's saved channel.
    TeamChannel,
    /// A Sports mapping that prefers the channel for the team.
    Mapping,
    /// The second feed is the team's saved channel; a mapping prefers the
    /// first.
    TeamChannelOverMapping,
}

#[derive(Debug, PartialEq, Eq)]
struct Picks {
    hub_ok: Feed,
    strip_tile: Feed,
    strip_pick: Feed,
}

/// Two channels' names and ids, in the playlist's order, which numbers them.
fn listed(playlist: &std::path::Path, names: [&'static str; 2]) -> [(&'static str, String); 2] {
    let playlist = std::fs::read_to_string(playlist).unwrap();
    let channels = iptv_providers::m3u::parse_m3u(&playlist).channels.items;
    let feeds = names.map(|name| {
        let channel = channels.iter().find(|channel| channel.name == name);
        (name, channel.unwrap().id.as_str().to_owned())
    });
    let at = names.map(|name| channels.iter().position(|channel| channel.name == name));
    assert!(at[0] < at[1], "the playlist no longer lists {names:?} so");
    feeds
}

fn prefer(path: &std::path::Path, source: iptv_store_sqlite::SourceId, id: String, target: Target) {
    let mut store = crate::isolated::open_database(path).unwrap();
    let incarnation = store.source_incarnation(source).unwrap();
    let saved = store.set_sports_mapping(
        Subject {
            source: source.0,
            incarnation,
            item: Item::Channel(id),
        },
        target,
        Some(Priority::Preferred),
        iptv_store_sqlite::InspectionAccess {
            unrestricted: true,
            grants: Vec::new(),
        },
    );
    assert!(saved.unwrap(), "the mapping was not accepted");
}

fn save(
    choice: Choice,
    [first, second]: [String; 2],
    path: &std::path::Path,
    source: iptv_store_sqlite::SourceId,
) {
    let team = TeamKey("nba:northport".into());
    let team_channel = |id: String| {
        let mut store = crate::isolated::open_database(path).unwrap();
        let incarnation = store.source_incarnation(source).unwrap();
        let mut preferences = store.sports_browse_preferences().unwrap();
        preferences.team_channels.insert(
            team.clone(),
            iptv_core::live::Identity {
                source: source.0,
                incarnation,
                channel: id,
            },
        );
        store.save_sports_browse_preferences(&preferences).unwrap();
    };
    match choice {
        Choice::Nothing => {}
        Choice::TeamChannel => team_channel(second),
        Choice::Mapping => prefer(path, source, second, Target::Team(team.clone())),
        Choice::TeamChannelOverMapping => {
            team_channel(second);
            prefer(path, source, first, Target::Team(team.clone()));
        }
    }
}

const CURRENT_SPOKEN: &str = "Northport versus Lake City";

fn tile(channel: &str, playing: bool) -> String {
    let playing = if playing { ", Playing" } else { "" };
    format!("id:recent-strip >> label:/{CURRENT_SPOKEN}, Live, {channel}{playing}/")
}

/// The one feed whose tile of the game is on the open strip.
#[track_caller]
fn named(app: &Headless, playing: bool) -> &'static str {
    let found: Vec<_> = FEEDS
        .into_iter()
        .filter(|channel| app.screen().matches(&tile(channel, playing)).unwrap())
        .collect();
    assert_eq!(found.len(), 1, "one feed names the game: {found:?}");
    found[0]
}

/// OK on the game in the hub, then the other game from the strip, then the
/// game's tile: what each picker took.
fn picks(home: crate::isolated::Home, choice: Choice) -> Picks {
    let server = streams();
    let playlist = home.path().join("synthetic.m3u");
    let order = std::cell::OnceCell::new();
    let mut fixture = launch_prepared(
        home,
        &server,
        false,
        two_feeds(crate::support::now()),
        |path, source| {
            let feeds = order.get_or_init(|| listed(&playlist, FEEDS));
            save(choice, feeds.clone().map(|feed| feed.1), path, source);
        },
        |_| {},
    );
    let order = order.get().expect("the lineup was written");
    let feed = |name: &str| {
        if name == order[0].0 {
            Feed::First
        } else {
            Feed::Second
        }
    };
    let app = &mut fixture.app;

    let opens = watch_from_the_hub(app);
    open_live_games(app);
    let hub_ok = feed(named(app, true));

    // Focus starts on the game that isn't playing.
    step(app.press_key("enter"));
    wait_open(app, opens);
    wait_text(app, "player-banner-game", OTHER_GAME);

    open_live_games(app);
    let strip_tile = named(app, false);
    let switched = iptv_app::player_opens(0);
    step(app.press(&tile(strip_tile, false)));
    wait_open(app, switched);
    wait_text(app, "player-banner-game", CURRENT_GAME);
    open_live_games(app);
    let strip_pick = feed(named(app, true));

    Picks {
        hub_ok,
        strip_tile: feed(strip_tile),
        strip_pick,
    }
}

#[test]
fn with_nothing_saved_the_hub_and_the_strip_take_the_first_feed() {
    let Some(home) = sports_home!() else { return };
    assert_eq!(
        picks(home, Choice::Nothing),
        Picks {
            hub_ok: Feed::First,
            strip_tile: Feed::First,
            strip_pick: Feed::First,
        }
    );
}

#[test]
fn a_saved_team_channel_moves_hub_ok_and_the_strip() {
    let Some(home) = sports_home!() else { return };
    assert_eq!(
        picks(home, Choice::TeamChannel),
        Picks {
            hub_ok: Feed::Second,
            strip_tile: Feed::Second,
            strip_pick: Feed::Second,
        }
    );
}

#[test]
fn a_preferred_mapping_moves_hub_ok_and_the_strip() {
    let Some(home) = sports_home!() else { return };
    assert_eq!(
        picks(home, Choice::Mapping),
        Picks {
            hub_ok: Feed::Second,
            strip_tile: Feed::Second,
            strip_pick: Feed::Second,
        }
    );
}

#[test]
fn a_saved_team_channel_beats_a_preferred_mapping_everywhere() {
    let Some(home) = sports_home!() else { return };
    assert_eq!(
        picks(home, Choice::TeamChannelOverMapping),
        Picks {
            hub_ok: Feed::Second,
            strip_tile: Feed::Second,
            strip_pick: Feed::Second,
        }
    );
}

/// The verified game's fixture with `choice` saved, `lock_second` protecting
/// the second feed. Returns the feeds' names, in the playlist's order.
fn verified_game(
    home: crate::isolated::Home,
    server: &Server,
    choice: Choice,
    lock_second: bool,
) -> (Fixture, [&'static str; 2]) {
    let playlist = home.path().join("synthetic.m3u");
    let order = std::cell::OnceCell::new();
    let fixture = launch_prepared(
        home,
        server,
        false,
        two_feeds(crate::support::now()),
        |path, source| {
            let feeds = order.get_or_init(|| listed(&playlist, FEEDS));
            save(choice, feeds.clone().map(|feed| feed.1), path, source);
            if lock_second {
                lock(server, path, source, &[feeds[1].0.to_owned()]);
            }
        },
        |_| {},
    );
    let names = order
        .get()
        .expect("the lineup was written")
        .clone()
        .map(|feed| feed.0);
    (fixture, names)
}

/// The product's promise, end to end. Sports drops a locked channel before any
/// picker sees it, so this cannot tell the pickers' own filter apart: that is
/// the store's `the_lineup_leaves_out_a_channel_that_is_not_available`.
#[test]
fn a_tile_never_takes_a_locked_feed() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let (mut fixture, [first, _]) = verified_game(home, &server, Choice::TeamChannel, true);
    let app = &mut fixture.app;
    watch_from_the_hub(app);
    open_live_games(app);
    assert_eq!(named(app, true), first);
    let switched = iptv_app::player_opens(0);
    step(app.press_key("enter"));
    wait_open(app, switched);
    wait_text(app, "player-banner-game", OTHER_GAME);
    open_live_games(app);
    assert_eq!(named(app, false), first);
}

#[test]
fn the_game_playing_keeps_its_feed_on_its_tile() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    // The mapping leads with the second feed; the viewer picks the first.
    let (mut fixture, [first, _]) = verified_game(home, &server, Choice::Mapping, false);
    let app = &mut fixture.app;
    open_rail_item(app, "Sports hub");
    wait_text(app, "sports-focused-event", CURRENT_GAME);
    step(app.long_press(&format!("id:sports-game >> text:{CURRENT_GAME} >> nth=0")));
    wait_panel_title(app, CURRENT_GAME);
    let opens = iptv_app::player_opens(0);
    step(app.press(&format!("id:menu-panel >> role:menuitem[/^{first}/]")));
    wait_open(app, opens);
    step(app.wait_for_gone("id:sports-screen", WAIT));
    open_live_games(app);
    assert_eq!(named(app, true), first);
}

/// The two channels nobody verified for the other game, the later listed one
/// preferred by a mapping.
fn unverified_game(
    home: crate::isolated::Home,
    server: &Server,
    mapped: bool,
) -> (Fixture, [&'static str; 2]) {
    let playlist = home.path().join("synthetic.m3u");
    let order = std::cell::OnceCell::new();
    let fixture = launch_prepared(
        home,
        server,
        false,
        two_candidates(crate::support::now()),
        |path, source| {
            let feeds = order.get_or_init(|| listed(&playlist, ["Local A", "Local C"]));
            if mapped {
                let league = Target::League(iptv_core::sports::LeagueKey("nba".into()));
                prefer(path, source, feeds[1].1.clone(), league);
            }
        },
        |_| {},
    );
    let names = order
        .get()
        .expect("the lineup was written")
        .clone()
        .map(|feed| feed.0);
    (fixture, names)
}

fn candidate_tile(channel: &str) -> String {
    format!("id:recent-strip >> label:/Red Valley versus Summit, Live, {channel}, /")
}

#[test]
fn a_preferred_mapping_moves_the_strips_unverified_feed() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let (mut fixture, [first, second]) = unverified_game(home, &server, true);
    let app = &mut fixture.app;
    watch_from_the_hub(app);
    open_live_games(app);
    assert!(app.screen().matches(&candidate_tile(second)).unwrap());

    // The hub, for the same lineup, lists the mapped channel first.
    step(app.press("id:recent-strip-hub"));
    let game = format!("id:sports-game >> text:{OTHER_GAME} >> nth=0");
    step(app.long_press(&game));
    wait_panel_title(app, OTHER_GAME);
    for name in [first, second] {
        step(app.wait_for(&format!("id:menu-panel >> role:menuitem[/^{name}/]")));
    }
    let top = "id:menu-panel >> role:menuitem[/^Local [AC]/] >> nth=0";
    assert!(
        app.screen()
            .matches(&format!("{top} >> text:/{second}/"))
            .unwrap(),
        "the hub lists the mapped channel first"
    );
}

/// End to end only: playing the channel to confirm it also gives it a play
/// count, which ranks it. That confirming alone leads is pinned by the store's
/// `a_channel_the_viewer_confirmed_leads_the_lineup_over_play_counts`.
#[test]
fn the_feed_the_viewer_confirmed_leads_the_strip() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let (mut fixture, [_, second]) = unverified_game(home, &server, false);
    let app = &mut fixture.app;
    open_candidate_panel(app);
    let opens = iptv_app::player_opens(0);
    step(app.press(&format!("id:menu-panel >> role:menuitem[/^{second}/]")));
    wait_open(app, opens);
    step(app.wait_for_gone("id:sports-screen", WAIT));
    step(app.wait_for("id:game-check-yes"));
    step(app.press("id:game-check-yes"));
    step(app.wait_for_gone("id:game-check", WAIT));
    // The other game plays, so this one's tile is chosen afresh.
    open_live_games(app);
    let switched = iptv_app::player_opens(0);
    step(app.press(&tile(FEEDS_OTHER, false)));
    wait_open(app, switched);
    wait_text(app, "player-banner-game", CURRENT_GAME);
    open_live_games(app);
    assert!(app.screen().matches(&candidate_tile(second)).unwrap());
}

#[test]
fn play_counts_move_the_strips_unverified_feed() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let playlist = home.path().join("synthetic.m3u");
    let order = std::cell::OnceCell::new();
    let mut fixture = launch_prepared(
        home,
        &server,
        false,
        two_candidates(crate::support::now()),
        |path, source| {
            // The viewer has watched only the later listed of the two candidates.
            let feeds = order.get_or_init(|| listed(&playlist, ["Local A", "Local C"]));
            let mut store = crate::isolated::open_database(path).unwrap();
            let lines = std::fs::read_to_string(&playlist).unwrap();
            let channels = iptv_providers::m3u::parse_m3u(&lines).channels.items;
            let watched = channels.iter().find(|channel| channel.name == feeds[1].0);
            let now = crate::support::now();
            store
                .record_watch(
                    source,
                    &watched.unwrap().id,
                    iptv_providers::model::ContentKind::Live,
                    now,
                    None,
                )
                .unwrap();
        },
        |_| {},
    );
    let [_, (second, _)] = order.get().expect("the lineup was written").clone();
    let app = &mut fixture.app;
    watch_from_the_hub(app);
    open_live_games(app);
    assert!(app.screen().matches(&candidate_tile(second)).unwrap());
}

/// Gives the later listed of the two verified feeds an archive, so that it
/// alone can play from kickoff. The launcher has imported the lineup by now, so
/// the catalog is replaced, not the playlist.
fn archive_the_second_feed(
    playlist: &std::path::Path,
    path: &std::path::Path,
    source: iptv_store_sqlite::SourceId,
    second: &str,
) {
    let mut channels =
        iptv_providers::m3u::parse_m3u(&std::fs::read_to_string(playlist).unwrap()).channels;
    let lines = std::fs::read_to_string(playlist).unwrap();
    let named = format!(",{second}");
    let rewritten: String = lines
        .lines()
        .map(|line| {
            if line.ends_with(&named) {
                line.replace(
                    "group-title=\"Generated\"",
                    "group-title=\"Generated\" catchup=\"shift\" catchup-days=\"2\"",
                ) + "\n"
            } else {
                format!("{line}\n")
            }
        })
        .collect();
    let parsed = iptv_providers::m3u::parse_m3u(&rewritten);
    channels.items = parsed.channels.items;
    crate::isolated::open_database(path)
        .unwrap()
        .replace_catalog(source, &parsed.groups, &channels.items, &[], &[])
        .unwrap();
}

#[test]
fn with_scores_hidden_the_strip_takes_the_feed_that_can_replay() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let playlist = home.path().join("synthetic.m3u");
    let order = std::cell::OnceCell::new();
    let mut fixture = launch_prepared(
        home,
        &server,
        false,
        two_feeds(crate::support::now()),
        |path, source| {
            order.get_or_init(|| {
                let feeds = listed(&playlist, FEEDS);
                archive_the_second_feed(&playlist, path, source, feeds[1].0);
                feeds
            });
        },
        |_| {},
    );
    let [_, (second, _)] = order.get().expect("the lineup was written").clone();
    let app = &mut fixture.app;

    // A feed that can replay makes hub OK ask; the game is half an hour in.
    let opens = iptv_app::player_opens(0);
    open_rail_item(app, "Sports hub");
    wait_text(app, "sports-focused-event", CURRENT_GAME);
    select(app);
    step(app.press("id:sports-start-over >> role:button[Watch live]"));
    step(app.run_for(DELAY));
    wait_open(app, opens);
    step(app.wait_for_gone("id:sports-screen", WAIT));

    // The other game plays, so this one's tile is chosen afresh.
    open_live_games(app);
    let switched = iptv_app::player_opens(0);
    step(app.press_key("enter"));
    wait_open(app, switched);
    wait_text(app, "player-banner-game", OTHER_GAME);
    open_live_games(app);
    assert_eq!(named(app, false), second);
}

#[test]
fn the_strip_never_names_a_hidden_channel() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let playlist = home.path().join("synthetic.m3u");
    // Local C alone may be showing the other game, and the viewer hid it.
    let mut fixture = launch_prepared(
        home,
        &server,
        false,
        two_live_games(crate::support::now(), false),
        |path, source| {
            let lines = std::fs::read_to_string(&playlist).unwrap();
            let channels = iptv_providers::m3u::parse_m3u(&lines).channels.items;
            let hidden = channels.iter().find(|channel| channel.name == "Local C");
            let mut store = crate::isolated::open_database(path).unwrap();
            store.set_hidden(source, &hidden.unwrap().id, true).unwrap();
        },
        |_| {},
    );
    let app = &mut fixture.app;
    watch_from_the_hub(app);
    open_live_games(app);
    for channel in ["Local A", "Local B", "Local C"] {
        assert!(!app.screen().matches(&candidate_tile(channel)).unwrap());
    }
}

/// Both teams of the game are followed, so each has a row in the hub, and each
/// has its own saved channel: Northport the second feed, Lake City the first.
/// Returns the feed OK takes on `row`'s game and the one the strip's tile
/// names once the other game plays.
fn team_row_picks(home: crate::isolated::Home, row: &str) -> (Feed, Feed) {
    use iptv_library::inspection::SportsPreference;
    let server = streams();
    let playlist = home.path().join("synthetic.m3u");
    let order = std::cell::OnceCell::new();
    let mut fixture = launch_prepared(
        home,
        &server,
        false,
        two_feeds(crate::support::now()),
        |path, source| {
            let [(_, first), (_, second)] = order.get_or_init(|| listed(&playlist, FEEDS)).clone();
            let mut store = crate::isolated::open_database(path).unwrap();
            let incarnation = store.source_incarnation(source).unwrap();
            let mut preferences = store.sports_browse_preferences().unwrap();
            for (team, channel) in [("nba:northport", second), ("nba:lake-city", first)] {
                store
                    .set_sports_follow(&SportsPreference::Team(team.into()), true)
                    .unwrap();
                preferences.team_channels.insert(
                    TeamKey(team.into()),
                    iptv_core::live::Identity {
                        source: source.0,
                        incarnation: incarnation.clone(),
                        channel,
                    },
                );
            }
            store.save_sports_browse_preferences(&preferences).unwrap();
        },
        |_| {},
    );
    let order = order.get().expect("the lineup was written").clone();
    let feed = |name: &str| {
        if name == order[0].0 {
            Feed::First
        } else {
            Feed::Second
        }
    };
    let app = &mut fixture.app;

    let opens = iptv_app::player_opens(0);
    open_rail_item(app, "Sports hub");
    wait_text(app, "sports-focused-event", CURRENT_GAME);
    step(app.wait_for("id:sports-team-row >> nth=1 >> id:sports-game"));
    wait_preferences(app);
    // The followed teams' rows come first, by name.
    assert_eq!(
        texts(app, "sports-team-name")[..2],
        ["Lake City", "Northport"]
    );
    let at = usize::from(row == "Northport");
    step(app.press(&format!("id:sports-team-row >> nth={at} >> id:sports-game")));
    select(app);
    wait_open(app, opens);
    step(app.press("id:sports-preview"));
    step(app.wait_for_gone("id:sports-screen", WAIT));
    open_live_games(app);
    let row_ok = feed(named(app, true));

    // The other game plays, so this one's tile is chosen afresh.
    let switched = iptv_app::player_opens(0);
    step(app.press_key("enter"));
    wait_open(app, switched);
    wait_text(app, "player-banner-game", OTHER_GAME);
    open_live_games(app);
    (row_ok, feed(named(app, false)))
}

#[test]
fn ok_on_the_first_teams_row_and_the_strip() {
    let Some(home) = sports_home!() else { return };
    assert_eq!(
        team_row_picks(home, "Northport"),
        (Feed::Second, Feed::Second)
    );
}

#[test]
fn ok_on_the_second_teams_row_and_the_strip() {
    let Some(home) = sports_home!() else { return };
    assert_eq!(
        team_row_picks(home, "Lake City"),
        (Feed::First, Feed::Second)
    );
}

/// The listings name no channel for the game; the viewer finds it in the
/// guide and says yes, then watches the other game on Local C.
///
/// The app reads the engine's paused clock, not the host's wall clock. The
/// game guide the viewer opens carries the second it was built at, and every
/// Sports snapshot re-projects it: on the host's clock a snapshot landing a
/// second later differs, the guide is rebuilt, and the rebuild closes the
/// groups column the viewer has just opened with Tab, so the rail never
/// shows (docs/test-stability.md category 3, the clock the app reads).
#[test]
fn a_channel_confirmed_from_the_guide_and_the_strip() {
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
    let listed = two_live_games(crate::support::now(), true);
    let unnamed = "NBA Basketball</title><category>Sports";
    let guide = listed.replace("Northport vs Lake City</title><category>NBA", unnamed);
    assert!(guide.contains(unnamed), "the generated guide changed");
    let mut fixture = launch_prepared(
        home,
        &server,
        false,
        guide,
        |path, _| {
            let file = path.parent().unwrap().join("settings.json");
            let (mut settings, _) =
                iptv_settings::Settings::from_json(&std::fs::read_to_string(&file).unwrap())
                    .unwrap();
            settings
                .set("guide.espn_fixtures", iptv_settings::Value::Bool(true))
                .unwrap();
            std::fs::write(file, settings.to_json_string()).unwrap();
        },
        |_| {},
    );
    let app = &mut fixture.app;
    open_rail_item(app, "Sports hub");
    step(app.long_press("id:sports-timeline >> role:cell[/^Northport – Lake City ·/] >> nth=0"));
    step(app.press("role:menuitem[/^Look for it: Basketball on your channels at /]"));
    wait_text(app, "guide-game-title", CURRENT_GAME);
    let opens = iptv_app::player_opens(0);
    step(app.press("id:guide-ui >> role:cell[/NBA Basketball/] >> nth=0"));
    wait_open(app, opens);
    step(app.press("id:game-check-yes"));
    step(app.wait_for("id:app-notice >> text:/^Saved on this /"));

    step(app.back());
    open_rail_item(app, "Sports hub");
    step(app.long_press(&format!("id:sports-game >> text:{OTHER_GAME} >> nth=0")));
    wait_panel_title(app, OTHER_GAME);
    let opens = iptv_app::player_opens(0);
    step(app.press("id:menu-panel >> role:menuitem[/^Local C/]"));
    wait_open(app, opens);
    step(app.wait_for_gone("id:sports-screen", WAIT));
    open_live_games(app);
    // The strip is up: the game playing has its tile.
    let playing = "id:recent-strip >> label:/Red Valley versus Summit, Live, Local C, Playing/";
    step(app.wait_for(playing));
    // And the other has a tile on the channel the viewer confirmed.
    let confirmed = "id:recent-strip >> label:/Northport versus Lake City, Live, Local B, /";
    assert!(app.screen().matches(confirmed).unwrap());
}
