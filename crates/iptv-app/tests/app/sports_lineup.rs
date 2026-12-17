//! Which feed of one live game each picker takes: OK on the game in the Sports
//! hub, the name on its tile in the Live games strip, and the channel that
//! tile plays. These pin today's behaviour for the lineup decision and move no
//! rule. Teams and channels are synthetic.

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

/// A feed by its place in the snapshot's order, which the strip follows. The
/// runtime orders two verified feeds of one source by channel id, a hash that
/// covers the mock server's port, so which name comes first differs per run.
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
}

#[derive(Debug, PartialEq, Eq)]
struct Picks {
    hub_ok: Feed,
    strip_tile: Feed,
    strip_pick: Feed,
}

/// The two feeds' names and channel ids, in snapshot order.
fn in_snapshot_order(playlist: &std::path::Path) -> [(&'static str, String); 2] {
    let playlist = std::fs::read_to_string(playlist).unwrap();
    let channels = iptv_providers::m3u::parse_m3u(&playlist).channels.items;
    let mut feeds = FEEDS.map(|name| {
        let channel = channels.iter().find(|channel| channel.name == name);
        (name, channel.unwrap().id.as_str().to_owned())
    });
    feeds.sort_by(|a, b| a.1.cmp(&b.1));
    feeds
}

fn save(choice: Choice, id: String, path: &std::path::Path, source: iptv_store_sqlite::SourceId) {
    let mut store = crate::isolated::open_database(path).unwrap();
    let incarnation = store.source_incarnation(source).unwrap();
    let team = TeamKey("nba:northport".into());
    match choice {
        Choice::Nothing => {}
        Choice::TeamChannel => {
            let mut preferences = store.sports_browse_preferences().unwrap();
            preferences.team_channels.insert(
                team,
                iptv_core::live::Identity {
                    source: source.0,
                    incarnation,
                    channel: id,
                },
            );
            store.save_sports_browse_preferences(&preferences).unwrap();
        }
        Choice::Mapping => {
            let saved = store.set_sports_mapping(
                Subject {
                    source: source.0,
                    incarnation,
                    item: Item::Channel(id),
                },
                Target::Team(team),
                Some(Priority::Preferred),
                iptv_store_sqlite::InspectionAccess {
                    unrestricted: true,
                    grants: Vec::new(),
                },
            );
            assert!(saved.unwrap(), "the mapping was not accepted");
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
            let feeds = order.get_or_init(|| in_snapshot_order(&playlist));
            save(choice, feeds[1].1.clone(), path, source);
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
fn a_saved_team_channel_moves_hub_ok_but_not_the_strip() {
    let Some(home) = sports_home!() else { return };
    assert_eq!(
        picks(home, Choice::TeamChannel),
        Picks {
            hub_ok: Feed::Second,
            strip_tile: Feed::First,
            strip_pick: Feed::First,
        }
    );
}

#[test]
fn a_preferred_mapping_moves_hub_ok_but_not_the_strip() {
    let Some(home) = sports_home!() else { return };
    assert_eq!(
        picks(home, Choice::Mapping),
        Picks {
            hub_ok: Feed::Second,
            strip_tile: Feed::First,
            strip_pick: Feed::First,
        }
    );
}
