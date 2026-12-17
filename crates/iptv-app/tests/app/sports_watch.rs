//! Games over full-screen video (Sports): the play bar's Live games, the
//! strip's live games, Right back to the previous game, Back to the hub,
//! the game's banner, and the "Is this…?" card on a channel nobody
//! verified. Locked channels are hidden from Sports listings, and returning
//! to a remembered game goes through Live TV admission, including the PIN.
//! Teams, channels and the PIN are synthetic.

use crate::{
    Headless,
    browse_fixture::open_rail_item,
    personalization::{Fixture, step},
    resume_favorites::{set_pin, unlock},
    sports_playback::{CURRENT_GAME, DELAY, WAIT, launch_prepared, select, streams, wait_open},
    sports_ui::{has_text, wait_panel_title, wait_text},
    support::Server,
};

macro_rules! sports_home {
    ($($fixtures:literal)?) => {{
        fn here() {}
        crate::isolated::run_with_env(
            std::any::type_name_of_val(&here),
            &[
                ("PATINA_SPORTS_HUB", "1"),
                $(("PATINA_TEST_SPORTS_FIXTURES", $fixtures),)?
            ],
        )
    }};
}

const OTHER_GAME: &str = "Red Valley – Summit";
const OTHER_GUIDE_TITLE: &str = "Red Valley vs Summit";

#[path = "sports_admission_pins.rs"]
mod admission_pins;
#[path = "sports_cast_pins.rs"]
mod cast_pins;
#[path = "sports_lineup.rs"]
mod lineup;
#[path = "present_started_sports.rs"]
mod present_started;
#[path = "sports_state_regressions.rs"]
mod regressions;
#[path = "sports_stalker_pins.rs"]
mod stalker_pins;
#[path = "sports_tune_lifecycle.rs"]
mod tune_lifecycle;
#[path = "tune_sequences_sports.rs"]
mod tune_sequences_sports;

/// Both generated games live now: Northport – Lake City on Local B, and
/// Red Valley – Summit on Local C. Without `verified`, Local C's listing
/// lacks its live marker and nothing verifies that it shows the game.
fn two_live_games(now: i64, verified: bool) -> String {
    let now = now.div_euclid(60) * 60;
    let later = format!(
        "start=\"{}\" stop=\"{}\"><title>Northport vs Summit</title><category>NBA</category><live/>",
        iptv_epg::format_xmltv_time(now + 3_600),
        iptv_epg::format_xmltv_time(now + 9_000)
    );
    let live = format!(
        "start=\"{}\" stop=\"{}\"><title>{OTHER_GUIDE_TITLE}</title><category>NBA</category>{}",
        iptv_epg::format_xmltv_time(now - 1_800),
        iptv_epg::format_xmltv_time(now + 3_600),
        if verified { "<live/>" } else { "" }
    );
    let xml = iptv_app::generated_sports_guide(now);
    assert!(xml.contains(&later), "the generated guide changed");
    xml.replace(&later, &live)
}

fn two_candidates(now: i64) -> String {
    let xml = two_live_games(now, false);
    let news = "<title>Generated live</title><category>News</category>";
    assert!(xml.contains(news));
    xml.replace(
        news,
        "<title>Red Valley vs Summit</title><category>NBA</category>",
    )
}

fn open_candidate_panel(app: &mut Headless) {
    open_rail_item(app, "Sports hub");
    let game = "id:sports-game >> text:Red Valley – Summit >> nth=0";
    step(app.long_press(game));
    wait_panel_title(app, OTHER_GAME);
    step(app.wait_for("id:menu-panel >> role:menuitem[/^Local A/]"));
    step(app.wait_for("id:menu-panel >> role:menuitem[/^Local C/]"));
}

/// Protects the named live channels until the synthetic PIN is entered.
/// Watching an unblocked channel revokes the unlock.
fn lock(
    server: &Server,
    path: &std::path::Path,
    source: iptv_store_sqlite::SourceId,
    names: &[String],
) {
    // The lineup `launch_prepared` writes, for its channels' ids.
    let playlist = format!(
        "#EXTM3U\n\
         #EXTINF:-1 tvg-id=\"a\" group-title=\"Generated\",Local A\n{}\n\
         #EXTINF:-1 tvg-id=\"b\" group-title=\"Generated\",Local B\n{}\n\
         #EXTINF:-1 tvg-id=\"c\" group-title=\"Generated\",Local C\n{}\n",
        server.url("/a.m3u8"),
        server.url("/b.m3u8"),
        server.url("/c.m3u8"),
    );
    let mut store = crate::isolated::open_database(path).unwrap();
    set_pin(&mut store);
    for channel in iptv_providers::m3u::parse_m3u(&playlist).channels.items {
        if names.contains(&channel.name) {
            store
                .set_parental_blocked(
                    &iptv_core::parental::Target::live(source.0, channel.id.as_str()),
                    true,
                )
                .unwrap();
        }
    }
    let file = path.parent().unwrap().join("settings.json");
    let (mut settings, _) =
        iptv_settings::Settings::from_json(&std::fs::read_to_string(&file).unwrap()).unwrap();
    settings
        .set("parental.live_enabled", iptv_settings::Value::Bool(true))
        .unwrap();
    settings
        .set(
            "parental.unlock_window",
            iptv_settings::Value::choice("until_unblocked_channel"),
        )
        .unwrap();
    std::fs::write(file, settings.to_json_string()).unwrap();
}

fn launch(
    server: &Server,
    home: crate::isolated::Home,
    verified: bool,
    locked: &[&str],
) -> Fixture {
    let locked: Vec<String> = locked.iter().map(|name| (*name).to_owned()).collect();
    launch_prepared(
        home,
        server,
        false,
        two_live_games(crate::support::now(), verified),
        |path, source| {
            if !locked.is_empty() {
                lock(server, path, source, &locked);
            }
        },
        |_| {},
    )
}

/// Plays Northport – Lake City from the hub, then full screen over it.
fn watch_from_the_hub(app: &mut Headless) -> u64 {
    let before = iptv_app::player_opens(0);
    open_rail_item(app, "Sports hub");
    wait_text(app, "sports-focused-event", CURRENT_GAME);
    wait_preferences(app);
    select(app);
    wait_open(app, before);
    step(app.press("id:sports-preview"));
    step(app.wait_for_gone("id:sports-screen", WAIT));
    iptv_app::player_opens(0)
}

/// The games can show before the saved team channels arrive, and OK until
/// then takes a feed as if none were saved.
fn wait_preferences(app: &mut Headless) {
    step(app.wait_outside(
        "the saved Sports preferences reach the hub",
        WAIT,
        iptv_app::sports_preferences_restored,
    ));
}

/// OK over the video opens the play bar; its Live games opens the strip.
fn open_live_games(app: &mut Headless) {
    if !app.screen().matches("id:play-bar-live-games").unwrap() {
        step(app.press_key("enter"));
    }
    step(app.wait_for("id:play-bar-live-games"));
    step(app.press("id:play-bar-live-games"));
    step(app.wait_for("id:recent-strip-hub"));
}

fn texts(app: &Headless, id: &str) -> Vec<String> {
    app.screen()
        .layout_nodes()
        .into_iter()
        .filter(|node| !node.hidden && node.test_id.as_deref() == Some(id))
        .filter_map(|node| node.text.map(|text| text.text.text.to_string()))
        .collect()
}

#[test]
fn a_tablets_back_button_over_a_game_from_the_hub_returns_to_the_hub() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let mut fixture = launch_prepared(
        home,
        &server,
        false,
        two_live_games(crate::support::now(), true),
        |_, _| {},
        |config| {
            config.environment.idiom = nsh_core::platform::Idiom::Pad;
            config.viewport =
                nsh_core::Size::new(nsh_core::prelude::px(1180.0), nsh_core::prelude::px(820.0));
        },
    );
    let app = &mut fixture.app;
    let playing = watch_from_the_hub(app);
    if !app.screen().matches("id:play-bar-back").unwrap() {
        step(app.press("id:video"));
    }
    step(app.wait_for("id:play-bar-back"));
    crate::tablet_journey::back_says(app, "Sports");
    step(app.press("id:play-bar-back"));
    step(app.wait_for("id:sports-screen"));
    assert_eq!(iptv_app::player_opens(0), playing);
}

#[test]
fn back_in_the_sports_hub_leaves_only_where_go_back_has_nothing_to_do() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let mut fixture = launch_prepared(
        home,
        &server,
        false,
        two_live_games(crate::support::now(), true),
        |_, _| {},
        |_| {},
    );
    let app = &mut fixture.app;
    open_rail_item(app, "Sports hub");
    step(app.wait_for("id:sports-screen"));
    // The hub takes Back itself, then the guide under it does.
    assert!(crate::back_prediction::back_or_prove_it_leaves(
        app,
        "the Sports hub"
    ));
    step(app.wait_for_gone("id:sports-screen", WAIT));
}

#[test]
fn nfl_strip_keeps_both_teams_and_the_same_card_space_on_tv() {
    let Some(home) = sports_home!() else { return };
    check_nfl_strip(home, nsh_core::platform::Idiom::Tv);
}

#[test]
fn nfl_strip_keeps_both_teams_on_a_tablet() {
    let Some(home) = sports_home!() else { return };
    check_nfl_strip(home, nsh_core::platform::Idiom::Pad);
}

fn check_nfl_strip(home: crate::isolated::Home, idiom: nsh_core::platform::Idiom) {
    use nsh_core::{Size, platform::Idiom, prelude::px};

    let server = streams();
    let xml = two_live_games(crate::support::now(), true)
        .replace("<category>NBA</category>", "<category>NFL</category>")
        .replace("Red Valley vs Summit", "New Harbor at High Plains");
    let mut fixture = launch_prepared(
        home,
        &server,
        false,
        xml,
        |_, _| {},
        |config| {
            config.environment.idiom = idiom;
            if idiom == Idiom::Pad {
                config.viewport = Size::new(px(740.0), px(900.0));
            }
        },
    );
    let app = &mut fixture.app;
    let opens = iptv_app::player_opens(0);
    open_rail_item(app, "Sports hub");
    if idiom == Idiom::Pad {
        step(app.press("role:button[More options for Northport – Lake City]"));
    } else {
        step(app.long_press("id:sports-timeline >> role:cell[/^Northport – Lake City/] >> nth=0"));
    }
    step(app.press("id:menu-panel >> role:menuitem[/^Local B/]"));
    wait_open(app, opens);
    step(app.wait_for_gone("id:sports-screen", WAIT));
    if idiom == Idiom::Pad {
        step(app.press("label:Video"));
    }
    open_live_games(app);

    const TITLE: &str = "recent-strip-game-matchup";
    const OTHER: &str = "New Harbor\nHigh Plains";
    const CURRENT: &str = "Northport\nLake City";
    wait_text(app, TITLE, OTHER);
    wait_text(app, TITLE, CURRENT);
    assert!(
        app.screen()
            .matches("id:recent-strip >> label:/New Harbor versus High Plains, Live, Local C/")
            .unwrap()
    );

    check_matchup_bounds(app, TITLE, OTHER);
    check_matchup_bounds(app, TITLE, CURRENT);
    if idiom == Idiom::Pad {
        return;
    }

    let cards = |app: &Headless| {
        app.screen()
            .layout_nodes()
            .into_iter()
            .filter(|node| node.test_id.as_deref() == Some("recent-strip-game"))
            .map(|node| (node.id, node.bounds))
            .collect::<Vec<_>>()
    };
    let initial_cards = cards(app);
    let names = texts(app, TITLE);
    let direction = if names[0] == OTHER { "right" } else { "left" };
    step(app.press_key(direction));
    wait_text(app, "recent-strip-focused-channel", "Local B");
    check_matchup_bounds(app, TITLE, CURRENT);
    assert_eq!(texts(app, TITLE), names);
    assert_eq!(cards(app), initial_cards);
}

fn check_matchup_bounds(app: &Headless, id: &str, title: &str) {
    use nsh_core::EllipsizeMode;

    let nodes = app.screen().layout_nodes();
    let label = nodes
        .iter()
        .find(|node| {
            node.test_id.as_deref() == Some(id)
                && node
                    .text
                    .as_ref()
                    .is_some_and(|text| text.text.text == title)
        })
        .expect("matchup text");
    let picture = nodes.iter().find(|node| node.id == label.parent).unwrap();
    let card = nodes.iter().find(|node| node.id == picture.parent).unwrap();
    let text = label.text.as_ref().unwrap();
    assert!(text.content.size.width.0 > 0.0);
    assert!(text.content.is_contained_within(&card.bounds));
    assert_eq!(text.text.max_lines, 2);
    assert_eq!(text.text.ellipsize, EllipsizeMode::Clip);
    for sibling in nodes.iter().filter(|node| {
        node.text.is_some()
            && node.id != label.id
            && (node.parent == picture.id || node.parent == card.id)
    }) {
        assert!(!text.content.intersects(&sibling.bounds));
    }
}

#[test]
fn strip_keeps_channel_suffixes_and_names_the_focused_feed_on_tv() {
    let Some(home) = sports_home!("1") else {
        return;
    };
    check_strip_channels(home, nsh_core::platform::Idiom::Tv);
}

#[test]
fn strip_keeps_channel_suffixes_and_names_the_focused_feed_on_tablet() {
    let Some(home) = sports_home!("1") else {
        return;
    };
    check_strip_channels(home, nsh_core::platform::Idiom::Pad);
}

fn check_strip_channels(home: crate::isolated::Home, idiom: nsh_core::platform::Idiom) {
    use std::fmt::Write as _;

    use iptv_providers::{SecretUrl, model::ContentKind};
    use iptv_settings::{Settings, Value};
    use iptv_store_sqlite::GuideSource;
    use nsh_core::{
        ApproxTextEngine, EllipsizeMode, Size, TextEngine, platform::Idiom, prelude::px,
    };

    const LONG_CHANNEL: &str = "Pinnacle Network International Football Main Event HD Multi-Audio";
    const COUNT: &str =
        "Live games, then recently watched · 1 more live game isn't on your channels";
    const SHORT_COUNT: &str = "1 more not on your channels";

    let server = streams();
    let now = crate::support::now();
    let guide = home.path().join("strip.xml");
    // The fixture for Northport – Lake City is live with no channel.
    let guide_xml = two_live_games(now, true).replace(
        "<title>Northport vs Lake City</title><category>NBA</category>",
        "<title>Bayview vs Milltown</title><category>NBA</category>",
    );
    std::fs::write(&guide, guide_xml).unwrap();
    let names = (1..=6)
        .map(|n| format!("Matchday Extra {n} HD"))
        .collect::<Vec<_>>();
    let url = server.url("/a.m3u8");
    let mut playlist = format!("#EXTM3U\n#EXTINF:-1 tvg-id=\"a\",Local A\n{url}\n");
    let lineup = [('b', names[0].as_str()), ('c', LONG_CHANNEL)]
        .into_iter()
        .chain(('d'..='h').zip(names[1..].iter().map(String::as_str)));
    for (id, name) in lineup {
        writeln!(
            playlist,
            "#EXTINF:-1 tvg-id=\"{id}\",{name}\n{url}?feed={id}"
        )
        .unwrap();
    }
    let mut settings = Settings::new();
    for key in ["general.resume_last_channel", "guide.autoplay"] {
        settings.set(key, Value::Bool(false)).unwrap();
    }
    settings
        .set("guide.espn_fixtures", Value::Bool(true))
        .unwrap();
    let mut fixture = crate::personalization::launch_playlist(
        home,
        settings,
        &playlist,
        |path, source| {
            let mut store = crate::isolated::open_database(path).unwrap();
            store
                .set_guide_sources(
                    source,
                    &[GuideSource {
                        feed: iptv_epg::FeedId(408),
                        provider_index: None,
                        url: SecretUrl::new(guide.to_string_lossy()),
                        name: Some("Generated strip guide".into()),
                        enabled: true,
                        shift_minutes: 0,
                    }],
                )
                .unwrap();
            let lineup = iptv_providers::m3u::parse_m3u(&playlist);
            for channel in &lineup.channels.items[3..] {
                store
                    .record_watch(source, &channel.id, ContentKind::Live, now, None)
                    .unwrap();
            }
        },
        |config| {
            config.environment.idiom = idiom;
            config.environment.os = nsh_core::platform::Os::Android;
            config.viewport = if idiom == Idiom::Pad {
                Size::new(px(740.0), px(900.0))
            } else {
                Size::new(px(960.0), px(540.0))
            };
        },
        |_| {},
    );
    let app = &mut fixture.app;
    step(app.wait_for_within("id:guide-row >> text:/Bayview vs Milltown/", WAIT));
    open_rail_item(app, "Sports hub");
    step(app.wait_for("id:sports-screen >> text:Northport – Lake City"));
    if idiom == Idiom::Pad {
        step(app.press("role:button[More options for Bayview – Milltown]"));
    } else {
        step(app.long_press("id:sports-timeline >> role:cell[/^Bayview – Milltown/] >> nth=0"));
    }
    let opens = iptv_app::player_opens(0);
    step(app.press(&format!("id:menu-panel >> role:menuitem[/^{} /]", names[0])));
    wait_open(app, opens);
    step(app.wait_for_gone("id:sports-screen", WAIT));
    if idiom == Idiom::Pad {
        step(app.press("label:Video"));
    }
    open_live_games(app);
    wait_text(app, "recent-strip-game-matchup", "Red Valley\nSummit");
    step(
        app.wait_until("the unwatchable games count", WAIT, |screen| {
            has_text(screen, "recent-strip-games-summary", COUNT)
                || has_text(screen, "recent-strip-games-summary", SHORT_COUNT)
        }),
    );

    let font = ApproxTextEngine;
    for scale in [1.3, 1.0] {
        step(app.set_environment("strip font scale", |env| env.font_scale = scale));
        let nodes = app.screen().layout_nodes();
        for (index, name) in names.iter().enumerate() {
            let card_id = if index == 0 {
                "recent-strip-game"
            } else {
                "recent-strip-channel"
            };
            let label = nodes
                .iter()
                .find_map(|node| {
                    let text = node.text.as_ref()?;
                    (text.text.text == name.as_str()
                        && nodes.iter().any(|parent| {
                            parent.id == node.parent && parent.test_id.as_deref() == Some(card_id)
                        }))
                    .then_some(text)
                })
                .unwrap_or_else(|| panic!("missing {card_id} label {name} at {scale}"));
            let natural = font.measure(&font.prepare(&label.text), None);
            assert!(
                natural.width > label.content.size.width,
                "{name} should need an ellipsis"
            );
            assert_eq!(label.text.max_lines, 1);
            assert_eq!(
                label.text.ellipsize,
                EllipsizeMode::Middle,
                "{name} must retain its suffix"
            );
            // The six names share their prefix. Each one has space for its
            // distinct ending in the retained half of a middle ellipsis.
            let suffix = format!("{} HD", index + 1);
            assert!(name.ends_with(&suffix));
            let glyph = natural.width.0 / name.chars().count() as f32;
            assert!(glyph * (2 * suffix.len() + 1) as f32 <= label.content.size.width.0);
        }
        let strip = nodes
            .iter()
            .find(|node| node.test_id.as_deref() == Some("recent-strip"))
            .unwrap();
        let count = nodes
            .iter()
            .find(|node| node.test_id.as_deref() == Some("recent-strip-games-summary"))
            .and_then(|node| node.text.as_ref())
            .expect("the unwatchable games count");
        assert!(matches!(count.text.text.as_ref(), COUNT | SHORT_COUNT));
        let count_size = font.measure(&font.prepare(&count.text), None);
        assert!(
            count_size.width <= count.content.size.width + px(1.0),
            "{idiom:?} at {scale} cuts the count: {count_size:?} in {:?}",
            count.content
        );
        assert!(count_size.height <= count.content.size.height + px(1.0));
        assert!(count.content.is_contained_within(&strip.bounds));

        let focused = nodes
            .iter()
            .find_map(|node| {
                let text = node.text.as_ref()?;
                (node.test_id.as_deref() == Some("recent-strip-focused-channel")
                    && text.text.text == LONG_CHANNEL)
                    .then_some(text)
            })
            .expect("focused game's full channel name in the strip heading");
        let focused_size = font.measure(&font.prepare(&focused.text), None);
        assert!(focused.content.size.width.0 > 0.0);
        assert!(focused_size.width > focused.content.size.width);
        assert_eq!(focused.text.ellipsize, EllipsizeMode::Middle);
        assert_eq!(focused.text.max_lines, 1);
        assert!(focused_size.height <= focused.content.size.height + px(1.0));
        assert!(focused.content.is_contained_within(&strip.bounds));
        assert!(!focused.content.intersects(&count.content));
    }

    if idiom == Idiom::Pad {
        // At this width the full count fits by itself, but the gap leaves
        // too little room to draw the focused channel's ellipsis.
        wait_text(app, "recent-strip-games-summary", COUNT);
        step(app.set_viewport(Size::new(px(612.0), px(900.0))));
        assert_eq!(texts(app, "recent-strip-games-summary"), [SHORT_COUNT]);
        let nodes = app.screen().layout_nodes();
        let channel = nodes
            .iter()
            .find(|node| node.test_id.as_deref() == Some("recent-strip-focused-channel"))
            .and_then(|node| node.text.as_ref())
            .expect("the focused feed in the narrow header");
        assert!(channel.content.size.width > px(40.0));
    }
}

#[test]
fn live_games_switch_games_and_right_and_back_return_with_the_game() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let mut fixture = launch(&server, home, true, &[]);
    let app = &mut fixture.app;
    let opens = watch_from_the_hub(app);

    // The game's banner: matchup, state, channel and how sure.
    wait_text(app, "player-banner-game", CURRENT_GAME);
    assert!(has_text(
        app.screen(),
        "player-banner-where",
        "Live · On your channels"
    ));

    let banner_hint = texts(app, "player-banner-hint");
    step(app.press_key("enter"));
    step(app.wait_for("id:play-bar-live-games"));
    assert_eq!(texts(app, "play-bar-live-games-label"), ["Live games"]);
    assert_eq!(banner_hint, ["Hold OK for Live games"]);
    assert!(
        app.screen()
            .accessibility_state("id:play-bar-play-pause")
            .unwrap()
            .selected
    );
    assert!(
        !app.screen()
            .accessibility_state("id:play-bar-live-games")
            .unwrap()
            .selected
    );

    open_live_games(app);
    assert_eq!(app.screen().count("id:recent-strip-game").unwrap(), 2);
    assert!(
        app.screen()
            .matches(
                "id:recent-strip >> label:/Northport versus Lake City, Live, Local B, Playing/"
            )
            .unwrap()
    );
    // Focus starts on the first game that isn't playing; OK switches.
    let requests = iptv_app::main_tune_requests();
    step(app.press_key("enter"));
    wait_open(app, opens);
    assert_eq!(iptv_app::main_tune_requests(), requests + 1);
    wait_text(app, "player-banner-game", OTHER_GAME);
    assert_eq!(
        texts(app, "player-banner-hint"),
        ["Hold OK for Live games · Right: back to Northport – Lake City"]
    );

    // Right returns to the previous game, as a game.
    let switched = iptv_app::player_opens(0);
    step(app.press_key("right"));
    wait_open(app, switched);
    wait_text(app, "player-banner-game", CURRENT_GAME);

    // Back returns to the hub, focused on the game playing, with the video
    // carrying on in the preview.
    let playing = iptv_app::player_opens(0);
    for _ in 0..3 {
        if app.screen().matches("id:sports-screen").unwrap() {
            break;
        }
        step(app.back());
    }
    step(app.wait_for("id:sports-screen"));
    wait_text(app, "sports-focused-event", CURRENT_GAME);
    assert_eq!(iptv_app::player_opens(0), playing);
    assert!(iptv_app::player_has_source(0));
}

pub(super) fn record_announcements(app: &mut Headless) -> crate::recorded::Recorded<Vec<String>> {
    let speech = crate::recorded::Recorded::<Vec<String>>::default();
    let heard = speech.clone();
    app.observe(move |_, batch| {
        for item in &batch.items {
            if let nsh_core::MountItem::Command {
                command: nsh_core::Command::Announce(text),
                ..
            } = item
            {
                heard.record(|announcements| announcements.push(text.clone()));
            }
        }
    });
    speech
}

#[test]
fn sports_playback_keeps_provider_scores_out_of_labels_and_announcements() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let playlist = home.path().join("synthetic.m3u");
    let now = crate::support::now().div_euclid(60) * 60;
    let next = format!(
        "<programme channel=\"c\" start=\"{}\" stop=\"{}\">\
         <title>Generated highlights 24 — 17</title></programme>",
        iptv_epg::format_xmltv_time(now + 3_600),
        iptv_epg::format_xmltv_time(now + 7_200),
    );
    let guide = two_live_games(now, true).replace("</tv>", &format!("{next}</tv>"));
    let mut fixture = launch_prepared(
        home,
        &server,
        false,
        guide,
        |path, source| {
            let channels =
                iptv_providers::m3u::parse_m3u(&std::fs::read_to_string(playlist).unwrap());
            let mut store = crate::isolated::open_database(path).unwrap();
            for (index, name) in [
                (1, "Meridian Sport · Thornwick United 2-1 Calderby Rovers"),
                (2, "Local Sports 24-17"),
            ] {
                store
                    .rename_channel(source, &channels.channels.items[index].id, Some(name))
                    .unwrap();
            }
        },
        |_| {},
    );
    let app = &mut fixture.app;
    let speech = record_announcements(app);

    let before = iptv_app::player_opens(0);
    open_rail_item(app, "Sports hub");
    wait_text(app, "sports-focused-event", CURRENT_GAME);
    step(app.wait_for("role:button[Show scores]"));
    select(app);
    wait_open(app, before);
    step(app.press("id:sports-preview"));
    step(app.wait_for_gone("id:sports-screen", WAIT));

    open_live_games(app);
    let tile = "id:recent-strip >> label:/^Red Valley versus Summit, Live, /";
    step(app.wait_for(tile));
    let tile_safe = !app
        .screen()
        .matches("id:recent-strip >> label:/^Red Valley versus Summit, Live, Local Sports 24-17/")
        .unwrap();
    let opens = iptv_app::player_opens(0);
    step(app.press_key("enter"));
    wait_open(app, opens);
    wait_text(app, "player-banner-game", OTHER_GAME);
    let banner_safe = !app
        .screen()
        .matches("id:player-banner >> text:/24-17/")
        .unwrap();
    let spoken = speech.wait(app, "Summit switch was announced", WAIT, |announcements| {
        announcements
            .iter()
            .any(|text| text.starts_with("Now playing Red Valley versus Summit on "))
    });
    let speech_safe = spoken.iter().all(|text| !text.contains("24-17"));

    step(app.press_key("i"));
    step(app.wait_for("id:player-card >> text:Red Valley – Summit"));
    let card_safe = !app
        .screen()
        .matches("id:player-card >> text:/24[- —]+17/")
        .unwrap();
    step(app.back());
    step(app.wait_for_gone("id:player-card", WAIT));
    step(app.press_key("enter"));
    wait_text(app, "bar-title", OTHER_GAME);
    let bar_safe = !app
        .screen()
        .matches("id:play-bar-layer >> text:/24[- —]+17/")
        .unwrap();
    assert_eq!(
        (tile_safe, banner_safe, speech_safe, card_safe, bar_safe),
        (true, true, true, true, true),
        "score-safe labels in the tile, banner, speech, Info card and play bar",
    );

    open_live_games(app);
    let history = "id:recent-strip-channel";
    step(app.wait_for(history));
    let history = app.screen().accessibility(Some(history)).unwrap().unwrap();
    let history_label = history.label.as_deref().unwrap_or(&history.name);
    let history_text_safe = !app
        .screen()
        .matches("id:recent-strip-channel >> text:/Thornwick United 2-1/")
        .unwrap();
    assert_eq!(
        (history_text_safe, !history_label.contains("2-1")),
        (true, true),
        "score-safe visible text and accessibility label for history: {history_label}",
    );
    step(app.wait_for("id:recent-strip-channel >> text:Channel 2"));
    assert_eq!(history_label, "Channel 2");

    step(app.back());
    step(app.wait_for_gone("id:recent-strip", WAIT));
    // Back closes the strip together with the bar; wait for it instead of
    // pressing a second Back that would leave the video.
    step(app.wait_for_gone("id:play-bar-layer", WAIT));
    step(app.press_key("left"));
    step(app.wait_for("id:channel-list >> role:row >> text:/Channel 3.*▶/"));
    step(app.wait_for("id:channel-list >> role:row >> text:Channel 2"));
    assert!(
        !app.screen()
            .matches("id:channel-list >> label:/2-1|24-17/")
            .unwrap()
    );
}

#[test]
fn shown_scores_stay_visible_in_live_playback_tiles_announcements_and_toggle_back() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let playlist = home.path().join("synthetic.m3u");
    let now = crate::support::now().div_euclid(60) * 60;
    let next = format!(
        "<programme channel=\"c\" start=\"{}\" stop=\"{}\">\
         <title>Generated highlights 24 — 17</title></programme>",
        iptv_epg::format_xmltv_time(now + 3_600),
        iptv_epg::format_xmltv_time(now + 7_200),
    );
    let guide = two_live_games(now, true).replace("</tv>", &format!("{next}</tv>"));
    let mut fixture = launch_prepared(
        home,
        &server,
        false,
        guide,
        |path, source| {
            let channels =
                iptv_providers::m3u::parse_m3u(&std::fs::read_to_string(playlist).unwrap());
            let mut store = crate::isolated::open_database(path).unwrap();
            for (index, name) in [
                (1, "Meridian Sport · Thornwick United 2-1 Calderby Rovers"),
                (2, "Local Sports 24-17"),
            ] {
                store
                    .rename_channel(source, &channels.channels.items[index].id, Some(name))
                    .unwrap();
            }
        },
        |_| {},
    );
    let app = &mut fixture.app;
    step(app.set_viewport(nsh_core::Size::new(
        nsh_core::prelude::px(1920.0),
        nsh_core::prelude::px(1080.0),
    )));
    let speech = record_announcements(app);

    let before = iptv_app::player_opens(0);
    open_rail_item(app, "Sports hub");
    wait_text(app, "sports-focused-event", CURRENT_GAME);
    step(app.press("role:button[Show scores]"));
    step(app.wait_for("role:button[Hide scores]"));
    select(app);
    wait_open(app, before);
    step(app.press("id:sports-preview"));
    step(app.wait_for_gone("id:sports-screen", WAIT));

    open_live_games(app);
    let tile = "id:recent-strip >> label:/^Red Valley versus Summit, Live, Local Sports 24-17/";
    step(app.wait_for(tile));
    let opens = iptv_app::player_opens(0);
    step(app.press_key("enter"));
    wait_open(app, opens);
    wait_text(app, "player-banner-game", OTHER_GAME);
    step(app.wait_for("id:player-banner >> text:/Local Sports 24-17/"));
    let spoken = speech.wait(app, "Summit switch was announced", WAIT, |announcements| {
        announcements
            .iter()
            .any(|text| text.starts_with("Now playing Red Valley versus Summit on "))
    });
    assert!(
        spoken
            .iter()
            .any(|text| text
                .starts_with("Now playing Red Valley versus Summit on Local Sports 24-17")),
        "expected announcement with score when scores are shown: {spoken:?}"
    );

    step(app.press_key("i"));
    step(app.wait_for("id:player-card >> text:Red Valley – Summit"));
    step(app.wait_for("id:player-card >> text:/Local Sports 24-17/"));
    step(app.wait_for("id:player-card >> text:/Generated highlights 24 — 17/"));
    step(app.back());
    step(app.wait_for_gone("id:player-card", WAIT));

    step(app.press_key("enter"));
    wait_text(app, "bar-title", OTHER_GAME);
    step(app.wait_for("id:play-bar-layer >> text:/Local Sports 24-17/"));
    step(app.wait_for("id:play-bar-layer >> text:/Generated highlights 24 — 17/"));

    open_live_games(app);
    step(app.wait_for("id:recent-strip-channel >> text:/Thornwick United 2-1/"));
    let history = app
        .screen()
        .accessibility(Some("id:recent-strip-channel"))
        .unwrap()
        .unwrap();
    let history_label = history.label.as_deref().unwrap_or(&history.name);
    assert!(
        history_label.contains("Thornwick United 2-1"),
        "expected recent strip accessibility label to show score: {history_label}"
    );

    step(app.back());
    step(app.wait_for_gone("id:recent-strip", WAIT));
    // Back closes the strip together with the bar; wait for it instead of
    // pressing a second Back that would leave the video.
    step(app.wait_for_gone("id:play-bar-layer", WAIT));
    step(app.press_key("left"));
    step(app.wait_for("id:channel-list >> role:row >> text:/Local Sports 24-17.*▶/"));
    step(app.wait_for("id:channel-list >> role:row >> text:/Thornwick United 2-1/"));
    // Close channel list, then return to Sports hub: global Show scores stays active for the session.
    step(app.back());
    step(app.back());
    step(app.wait_for("id:sports-screen"));
    step(app.wait_for("role:button[Hide scores]"));
    step(app.press("role:button[Hide scores]"));
    step(app.wait_for("role:button[Show scores]"));
    step(app.press("id:sports-preview"));
    step(app.wait_for_gone("id:sports-screen", WAIT));

    step(app.press_key("i"));
    step(app.wait_for("id:player-card >> text:Red Valley – Summit"));
    step(app.wait_for("id:player-card >> text:/Channel [0-9]+/"));
    assert!(
        !app.screen()
            .matches("id:player-card >> text:/24[- —]+17/")
            .unwrap(),
        "toggling Hide scores masks Info card again"
    );
    step(app.back());
    step(app.wait_for_gone("id:player-card", WAIT));
    open_live_games(app);
    step(app.wait_for("id:recent-strip-channel >> text:Channel 2"));
    assert!(
        !app.screen()
            .matches("id:recent-strip >> label:/24-17|2-1/")
            .unwrap(),
        "toggling Hide scores masks Live games and recent tiles again"
    );
}

#[test]
fn desktop_history_keeps_sports_channel_scores_out_of_the_chooser() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let playlist = home.path().join("synthetic.m3u");
    let guide = two_live_games(crate::support::now(), true);
    let mut fixture = launch_prepared(
        home,
        &server,
        false,
        guide,
        |path, source| {
            let channels =
                iptv_providers::m3u::parse_m3u(&std::fs::read_to_string(playlist).unwrap());
            crate::isolated::open_database(path)
                .unwrap()
                .rename_channel(
                    source,
                    &channels.channels.items[1].id,
                    Some("Meridian Sport · Thornwick United 2-1 Calderby Rovers"),
                )
                .unwrap();
        },
        |config| config.environment.idiom = nsh_core::platform::Idiom::Desktop,
    );
    let app = &mut fixture.app;
    watch_from_the_hub(app);
    step(app.press_key("shift+right"));
    let chooser = "id:chooser-items";
    step(app.wait_for("text:Recently watched"));
    step(app.wait_for(&format!("{chooser} >> text:/Northport vs Lake City/")));
    assert!(
        !app.screen()
            .matches(&format!("{chooser} >> text:/Thornwick United 2-1/"))
            .unwrap()
    );
    assert!(
        !app.screen()
            .matches(&format!("{chooser} >> label:/Thornwick United 2-1/"))
            .unwrap()
    );
}

#[test]
fn entering_full_screen_keeps_following_results_visible_after_show_scores() {
    let Some(home) = sports_home!() else { return };
    assert_following_results(
        home,
        "Northport 2 Lake City 1 (FT)",
        "Red Valley wins on penalties",
        true,
    );
}

#[test]
fn following_results_for_teams_outside_the_snapshot_are_hidden() {
    let Some(home) = sports_home!() else { return };
    assert_following_results(
        home,
        "Thornwick United 2 v 1 Calderby Rovers (FT)",
        "Thornwick United 2 Calderby Rovers 1 Highlights",
        false,
    );
}

fn assert_following_results(
    home: crate::isolated::Home,
    first: &str,
    second: &str,
    show_scores: bool,
) {
    let server = streams();
    let now = crate::support::now().div_euclid(60) * 60;
    let start = iptv_epg::format_xmltv_time(now + 3_600);
    let stop = iptv_epg::format_xmltv_time(now + 7_200);
    let forms = [("b", CURRENT_GAME, first), ("c", OTHER_GAME, second)];
    let mut guide = two_live_games(now, true);
    for (channel, _, result) in forms {
        guide.insert_str(
            guide.len() - "</tv>".len(),
            &format!(
                "<programme channel=\"{channel}\" start=\"{start}\" stop=\"{stop}\">\
                 <title>{result}</title></programme>"
            ),
        );
    }
    let mut fixture = launch_prepared(home, &server, false, guide, |_, _| {}, |_| {});
    let app = &mut fixture.app;
    step(app.set_viewport(nsh_core::Size::new(
        nsh_core::prelude::px(1920.0),
        nsh_core::prelude::px(1080.0),
    )));

    let before = iptv_app::player_opens(0);
    open_rail_item(app, "Sports hub");
    wait_text(app, "sports-focused-event", CURRENT_GAME);
    select(app);
    wait_open(app, before);
    if show_scores {
        step(app.press("role:button[Show scores]"));
        step(app.wait_for("role:button[Hide scores]"));
    }
    step(app.press("id:sports-preview"));
    step(app.wait_for_gone("id:sports-screen", WAIT));

    let mut seen = Vec::new();
    for (channel, game, result) in forms {
        if channel == "c" {
            let before = iptv_app::player_opens(0);
            open_live_games(app);
            step(app.press_key("enter"));
            wait_open(app, before);
            wait_text(app, "player-banner-game", game);
        }
        seen.push((result, next_title_on_player_surfaces(app, game, result)));
    }
    let expected = [show_scores; 4];
    assert!(
        seen.iter().all(|(_, surfaces)| *surfaces == expected),
        "unexpected result visibility across card/bar surfaces (expected {expected:?}): {seen:?}"
    );

    step(app.back());
    let expected_button = if show_scores {
        "role:button[Hide scores]"
    } else {
        "role:button[Show scores]"
    };
    step(app.wait_for(expected_button));
}

fn accessibility_contains(app: &Headless, result: &str) -> bool {
    let screen = app.screen();
    let mut pending = vec![
        screen
            .accessibility(None)
            .unwrap()
            .expect("accessibility tree"),
    ];
    let mut accessible = false;
    while let Some(node) = pending.pop() {
        accessible |= [
            Some(node.name.as_str()),
            node.label.as_deref(),
            node.description.as_deref(),
            node.value.as_deref(),
        ]
        .into_iter()
        .flatten()
        .any(|label| label.contains(result));
        pending.extend(node.children);
    }
    accessible
}

pub(super) fn next_title_on_player_surfaces(
    app: &mut Headless,
    game: &str,
    result: &str,
) -> [bool; 4] {
    fn contains_result(app: &Headless, scope: &str, result: &str) -> [bool; 2] {
        let accessible = accessibility_contains(app, result);
        let text = texts(app, scope).iter().any(|label| label.contains(result));
        [text, accessible]
    }

    step(app.press_key("i"));
    wait_text(app, "player-card-title", game);
    let [card, card_accessible] = contains_result(app, "player-card-next", result);
    step(app.back());
    step(app.wait_for_gone("id:player-card", WAIT));
    step(app.press_key("enter"));
    wait_text(app, "bar-title", game);
    let [bar, bar_accessible] = contains_result(app, "bar-next", result);
    step(app.back());
    step(app.wait_for_gone("id:play-bar-layer", WAIT));
    [card, card_accessible, bar, bar_accessible]
}

#[test]
fn a_game_on_a_locked_channel_is_offered_nowhere() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let mut fixture = launch(&server, home, true, &["Local C"]);
    let app = &mut fixture.app;
    let opens = watch_from_the_hub(app);
    open_live_games(app);
    // Sports reads a locked channel's guide only once it is unlocked, so the
    // game it shows is in neither the hub nor Live games, and is not counted.
    assert_eq!(app.screen().count("id:recent-strip-game").unwrap(), 1);
    assert_eq!(
        texts(app, "recent-strip-games-summary"),
        ["Live games, then recently watched"]
    );
    assert_eq!(iptv_app::player_opens(0), opens);
}

/// Plays the unverified Summit game from the strip; the card asks.
fn ask_about_summit(app: &mut Headless) -> u64 {
    let opens = watch_from_the_hub(app);
    open_live_games(app);
    assert!(
        app.screen()
            .matches(
                "id:recent-strip >> label:/Red Valley versus Summit, Live, Local C, Not verified/"
            )
            .unwrap()
    );
    step(app.press_key("enter"));
    wait_open(app, opens);
    step(app.wait_for("id:game-check"));
    assert!(
        app.screen()
            .matches("id:game-check >> text:Is this Red Valley – Summit?")
            .unwrap()
    );
    iptv_app::player_opens(0)
}

#[test]
fn a_game_started_in_preview_is_announced_on_entering_fullscreen() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let mut fixture = launch(&server, home, true, &[]);
    let app = &mut fixture.app;
    let speech = record_announcements(app);
    let opens = iptv_app::player_opens(0);
    open_rail_item(app, "Sports hub");
    wait_text(app, "sports-focused-event", CURRENT_GAME);
    select(app);
    wait_open(app, opens);
    let announced = |texts: &Vec<String>| {
        texts
            .iter()
            .any(|text| text.starts_with("Now playing Northport versus Lake City on "))
    };
    speech.never("preview is quiet", announced);
    step(app.press("id:sports-preview"));
    step(app.wait_for_gone("id:sports-screen", WAIT));
    speech.wait(app, "the full-screen game was announced", WAIT, announced);
}

#[test]
fn a_pending_channel_change_shows_the_destination_instead_of_the_previous_game() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let mut fixture = launch(&server, home, true, &[]);
    let app = &mut fixture.app;
    let opens = watch_from_the_hub(app);
    wait_text(app, "player-banner-game", CURRENT_GAME);
    step(app.press_key("up"));
    step(app.wait_for("id:player-banner >> text:/Local C/"));
    assert!(!app.screen().matches("id:player-banner-game").unwrap());
    assert_eq!(
        iptv_app::player_opens(0),
        opens,
        "the switch delay has not elapsed"
    );
}

#[test]
fn a_verified_tile_reauthorizes_while_the_main_channel_waits_for_a_pin() {
    let Some(home) = sports_home!() else { return };
    reauthorize_verified_tile(home, true);
}

#[test]
fn a_verified_tile_reauthorizes_across_the_main_games_own_reopen() {
    let Some(home) = sports_home!() else { return };
    reauthorize_verified_tile(home, false);
}

#[test]
fn a_protected_verified_tile_prompts_after_the_main_game_reopens() {
    use nsh_core::{EventKind, EventPayload, MountItem, NodeId};
    use serde_json::json;
    use std::time::Duration;

    let Some(home) = sports_home!() else { return };
    let server = streams();
    let mut fixture = launch_prepared(
        home,
        &server,
        false,
        two_live_games(crate::support::now(), true),
        |path, source| {
            lock(&server, path, source, &["Local C".to_owned()]);
            let file = path.parent().unwrap().join("settings.json");
            let (mut settings, _) =
                iptv_settings::Settings::from_json(&std::fs::read_to_string(&file).unwrap())
                    .unwrap();
            settings
                .set(
                    "parental.unlock_window",
                    iptv_settings::Value::choice("until_restart"),
                )
                .unwrap();
            std::fs::write(file, settings.to_json_string()).unwrap();
        },
        |_| {},
    );
    let app = &mut fixture.app;
    let main = crate::vod_library::player(app);
    let players = crate::recorded::Recorded::<[Option<(NodeId, u64, String)>; 2]>::default();
    let observed = players.clone();
    app.observe(move |_, batch| {
        for item in &batch.items {
            if let MountItem::ComponentProps { id, props } = item {
                for (name, value) in props {
                    if name.as_ref() == "source"
                        && let Some(source) = value.as_ref()
                        && let Some(token) = source["token"].as_u64()
                        && let Some(url) = crate::support::upstream_source(source)["url"].as_str()
                    {
                        observed.record(|players| {
                            players[usize::from(*id != main)] = Some((*id, token, url.to_owned()))
                        });
                    }
                }
            }
        }
    });
    let send = |app: &mut Headless, (id, token, _): &(NodeId, u64, String), name: &str| {
        let data = match name {
            "state" => json!({"token": token, "state": "ready"}),
            _ => json!({"token": token, "allowed": true}),
        };
        app.engine().control().dispatch_event(
            *id,
            EventKind::NativeEvent,
            EventPayload::Native {
                name: name.into(),
                data,
            },
        );
        app.settle();
    };

    // Unlock Local C in the guide so both games are visible in Sports hub during setup.
    const PIN_WAIT: Duration = Duration::from_secs(20);
    let before_unlock = iptv_app::player_opens(0);
    step(app.press("id:guide-ui >> label:/Local C/"));
    step(app.run_for(DELAY));
    unlock(app);
    step(app.wait_for_gone(PIN_PROMPT, PIN_WAIT));
    wait_open(app, before_unlock);

    let before = iptv_app::player_opens(0);
    open_rail_item(app, "Sports hub");
    wait_text(app, "sports-focused-event", CURRENT_GAME);
    select(app);
    wait_open(app, before);
    step(app.long_press("id:sports-game >> text:Red Valley – Summit >> nth=0"));
    step(app.press("id:menu-panel >> role:menuitem[Add Local C live to multiview]"));
    step(app.run_for(DELAY));
    let expected = [server.url("/b.m3u8"), server.url("/c.m3u8")];
    let [game, tile] = players
        .wait(app, "both games published", WAIT, |p| {
            p[0].as_ref().is_some_and(|(_, _, url)| url == &expected[0])
                && p[1].as_ref().is_some_and(|(_, _, url)| url == &expected[1])
        })
        .map(Option::unwrap);
    send(app, &tile, "state");
    let opens = [0, 1].map(iptv_app::player_opens);

    // Relock before foreground resume so Local C needs a PIN while main Local B reopens.
    send(app, &game, "test.parental.lock");

    // Hold main's foreground reopen so the protected tile hits the PIN gate while main is busy.
    let deferred_before = iptv_app::deferred_tile_prompts();
    let first = iptv_app::hold_source_preparation();
    send(app, &game, "reauthorize");
    step(app.wait_outside("main starts preparing", WAIT, || {
        first.wait_entered(Duration::ZERO)
    }));
    send(app, &tile, "reauthorize");
    step(app.wait_outside("tile prompt deferred", WAIT, || {
        iptv_app::deferred_tile_prompts() > deferred_before
    }));
    assert!(!app.screen().matches(PIN_PROMPT).unwrap());
    drop(first);

    let next_main = players.wait(app, "main resumes", WAIT, |p| {
        p[0].as_ref().is_some_and(|(id, token, url)| {
            *id == game.0 && *token != game.1 && url == &expected[0]
        })
    });
    send(app, next_main[0].as_ref().unwrap(), "state");
    unlock(app);
    crate::parental::wait_for_unlock(app);
    let next_tile = players.wait(app, "protected tile resumes after main", PIN_WAIT, |p| {
        p[1].as_ref().is_some_and(|(id, token, url)| {
            *id == tile.0 && *token != tile.1 && url == &expected[1]
        })
    });
    send(app, next_tile[1].as_ref().unwrap(), "state");
    assert_eq!(iptv_app::player_opens(0), opens[0] + 1);
    assert_eq!(iptv_app::player_opens(1), opens[1] + 1);
}

/// A tile's game is Sports' to reopen. A lost connection must not be
/// reconnected as an ordinary channel: the airing may have ended or changed,
/// so the tile shows that the channel is unavailable instead.
#[test]
fn a_verified_tile_that_loses_its_stream_is_not_reconnected_as_a_channel() {
    use nsh_core::{EventKind, EventPayload, MountItem, NodeId};
    use serde_json::json;
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let mut fixture = launch(&server, home, true, &["Local A"]);
    let app = &mut fixture.app;
    let main = crate::vod_library::player(app);
    let tile = crate::recorded::Recorded::<Option<(NodeId, u64)>>::default();
    let observed = tile.clone();
    app.observe(move |_, batch| {
        for item in &batch.items {
            if let MountItem::ComponentProps { id, props } = item
                && *id != main
            {
                for (name, value) in props {
                    if name.as_ref() == "source"
                        && let Some(token) = value.as_ref().and_then(|v| v["token"].as_u64())
                    {
                        observed.record(|latest| *latest = Some((*id, token)));
                    }
                }
            }
        }
    });
    let before = iptv_app::player_opens(0);
    open_rail_item(app, "Sports hub");
    wait_text(app, "sports-focused-event", CURRENT_GAME);
    select(app);
    wait_open(app, before);
    step(app.long_press("id:sports-game >> text:Red Valley – Summit >> nth=0"));
    step(app.press("id:menu-panel >> role:menuitem[Add Local C live to multiview]"));
    step(app.run_for(DELAY));
    let (node, token) = tile
        .wait(app, "the tile's game published", WAIT, Option::is_some)
        .expect("a tile source");
    let send = |app: &mut Headless, name: &str, data: serde_json::Value| {
        app.engine().control().dispatch_event(
            node,
            EventKind::NativeEvent,
            EventPayload::Native {
                name: name.into(),
                data,
            },
        );
        app.settle();
    };
    send(app, "state", json!({"token": token, "state": "ready"}));
    let opens = iptv_app::player_opens(1);

    send(
        app,
        "error",
        json!({"token": token, "code": "ERROR_CODE_IO_NETWORK_CONNECTION_FAILED"}),
    );
    // The reconnect's backoff comes due.
    step(app.run_for(std::time::Duration::from_secs(5)));

    step(app.wait_for("id:multiview-tile >> text:This channel has no stream address."));
    assert_eq!(iptv_app::player_opens(1), opens);
}

fn reauthorize_verified_tile(home: crate::isolated::Home, pin: bool) {
    use nsh_core::{EventKind, EventPayload, MountItem, NodeId};
    use serde_json::json;
    use std::time::Duration;

    let server = streams();
    let mut fixture = launch(&server, home, true, &["Local A"]);
    let app = &mut fixture.app;
    let main = crate::vod_library::player(app);
    let players = crate::recorded::Recorded::<[Option<(NodeId, u64, String)>; 2]>::default();
    let observed = players.clone();
    app.observe(move |_, batch| {
        for item in &batch.items {
            if let MountItem::ComponentProps { id, props } = item {
                for (name, value) in props {
                    if name.as_ref() == "source"
                        && let Some(source) = value.as_ref()
                        && let Some(token) = source["token"].as_u64()
                        && let Some(url) = crate::support::upstream_source(source)["url"].as_str()
                    {
                        observed.record(|players| {
                            players[usize::from(*id != main)] = Some((*id, token, url.to_owned()))
                        });
                    }
                }
            }
        }
    });
    let send = |app: &mut Headless, (id, token, _): &(NodeId, u64, String), name: &str| {
        let data = match name {
            "state" => json!({"token": token, "state": "ready"}),
            _ => json!({"token": token, "allowed": true}),
        };
        app.engine().control().dispatch_event(
            *id,
            EventKind::NativeEvent,
            EventPayload::Native {
                name: name.into(),
                data,
            },
        );
        app.settle();
    };

    let before = iptv_app::player_opens(0);
    open_rail_item(app, "Sports hub");
    wait_text(app, "sports-focused-event", CURRENT_GAME);
    select(app);
    wait_open(app, before);
    step(app.long_press("id:sports-game >> text:Red Valley – Summit >> nth=0"));
    step(app.press("id:menu-panel >> role:menuitem[Add Local C live to multiview]"));
    step(app.run_for(DELAY));
    let expected = [server.url("/b.m3u8"), server.url("/c.m3u8")];
    let [game, tile] = players
        .wait(app, "both games published", WAIT, |p| {
            p[0].as_ref().is_some_and(|(_, _, url)| url == &expected[0])
                && p[1].as_ref().is_some_and(|(_, _, url)| url == &expected[1])
        })
        .map(Option::unwrap);
    send(app, &tile, "state");
    let opens = [0, 1].map(iptv_app::player_opens);
    let resumed = |app: &mut Headless, (id, token, _): &(NodeId, u64, String), what| {
        let surface = usize::from(*id != main);
        let next = players.wait(app, what, WAIT, |p| {
            p[surface].as_ref().is_some_and(|(player, next, url)| {
                player == id && next != token && url == &expected[surface]
            })
        });
        send(app, next[surface].as_ref().unwrap(), "state");
    };

    if pin {
        // A full-screen detour keeps Local C mounted. Ch− on Local B asks for A's PIN.
        for _ in 0..2 {
            if app.screen().matches("id:multiview-menu").unwrap() {
                break;
            }
            step(app.press("id:multiview-ui >> role:button[/^Local B/]"));
        }
        step(app.press("id:multiview-menu >> text:Full screen"));
        step(app.wait_for_gone("id:multiview-tile", WAIT));
        step(app.press_key("down"));
        step(app.run_for(DELAY));
        step(app.wait_for(PIN_PROMPT));
        send(app, &tile, "reauthorize");
        resumed(app, &tile, "the tile resumes behind the PIN");
        step(app.press("id:parental-cancel"));
        step(app.wait_for_gone(PIN_PROMPT, WAIT));
        assert_eq!(iptv_app::player_opens(0), opens[0]);
    } else {
        // The host asks once per player. Main finishes first, changing only its own session.
        let first = iptv_app::hold_source_preparation();
        send(app, &game, "reauthorize");
        step(app.wait_outside("main starts preparing", WAIT, || {
            first.wait_entered(Duration::ZERO)
        }));
        let second = iptv_app::hold_source_preparation();
        send(app, &tile, "reauthorize");
        step(app.wait_outside("tile starts preparing", WAIT, || {
            second.wait_entered(Duration::ZERO)
        }));
        drop(first);
        resumed(app, &game, "the main game resumes");
        drop(second);
        resumed(app, &tile, "the tile resumes");
        assert_eq!(iptv_app::player_opens(0), opens[0] + 1);
    }
    assert_eq!(iptv_app::player_opens(1), opens[1] + 1);
}

#[test]
fn the_multiview_grid_hides_the_game_question_after_the_picker_closes() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let mut fixture = launch(&server, home, false, &[]);
    let app = &mut fixture.app;
    let speech = record_announcements(app);
    start_summit_before_ready(app);
    step(app.press_key("m"));
    step(app.wait_for("id:play-bar-layer"));
    if !app.screen().matches("id:play-bar-multiview").unwrap() {
        step(app.press("label:Video"));
    }
    step(app.press("id:play-bar-multiview"));
    step(app.wait_for("id:multiview-picker"));
    step(app.back());
    step(app.wait_for_gone("id:multiview-picker", WAIT));
    step(app.wait_for("id:multiview-ui"));
    crate::cov_data_player::send(app, "state", serde_json::json!({"state": "ready"}));
    speech.wait(
        app,
        "the game was admitted while multiview was open",
        WAIT,
        |texts| {
            texts
                .iter()
                .any(|text| text.starts_with("Now playing Red Valley versus Summit on "))
        },
    );
    assert!(!app.screen().matches("id:game-check").unwrap());
}

fn launch_with_long_menu_details(home: crate::isolated::Home, server: &Server) -> Fixture {
    use iptv_settings::{KeyBinding, PressKind, Settings, Value, keys};

    launch_prepared(
        home,
        server,
        false,
        two_live_games(crate::support::now(), false),
        |path, _| {
            let file = path.parent().unwrap().join("settings.json");
            let (mut settings, _) =
                Settings::from_json(&std::fs::read_to_string(&file).unwrap()).unwrap();
            settings
                .set(
                    keys::KEY_OVERRIDES.as_str(),
                    Value::KeyBindings(vec![KeyBinding::new(
                        Some("player"),
                        "menu",
                        PressKind::Long,
                        "show_details",
                    )]),
                )
                .unwrap();
            std::fs::write(file, settings.to_json_string()).unwrap();
        },
        |_| {},
    )
}

#[test]
fn game_question_allows_a_long_menu_press_to_open_details() {
    use crate::{AppHeadlessExt, headless::KeyPhase};
    use nsh_tv::RemoteKey;
    use std::time::Duration;

    let Some(home) = sports_home!() else { return };
    let server = streams();
    let mut fixture = launch_with_long_menu_details(home, &server);
    let app: &mut Headless = &mut fixture.app;
    ask_about_summit(app);
    iptv_app::use_remote_key_phases();
    step(app.remote_phase(RemoteKey::Menu, KeyPhase::Down));
    step(app.run_for(Duration::from_millis(600)));
    wait_text(app, "menu-title", OTHER_GAME);
    step(app.remote_phase(RemoteKey::Menu, KeyPhase::Up));
}

/// Starts the unverified tune, withholds Ready and waits for video to own input.
fn start_summit_before_ready(app: &mut Headless) {
    let opens = watch_from_the_hub(app);
    open_live_games(app);
    step(app.press_key("enter"));
    step(app.wait_for_gone("id:recent-strip", WAIT));
    step(
        app.wait_outside("the unverified channel reached the player", WAIT, || {
            iptv_app::player_opens(0) > opens
        }),
    );
}

#[test]
fn a_due_frame_rate_switch_waits_for_the_game_question_to_yield() {
    use crate::rate_match::{Props, display, observe_props, pacing, requested, send, source_token};
    use iptv_settings::{Settings, Value, keys};
    use serde_json::json;
    use std::time::Duration;

    fn here() {}
    let Some(home) = crate::isolated::run_with_env(
        std::any::type_name_of_val(&here),
        &[
            ("PATINA_SPORTS_HUB", "1"),
            ("IPTV_TEST_DEVICE_SIGNALS", "1"),
            ("IPTV_TEST_PLATFORM", "android"),
        ],
    ) else {
        return;
    };
    let server = streams();
    let mut fixture = launch_prepared(
        home,
        &server,
        false,
        two_live_games(crate::support::now(), false),
        |path, _| {
            let file = path.parent().unwrap().join("settings.json");
            let (mut settings, _) =
                Settings::from_json(&std::fs::read_to_string(&file).unwrap()).unwrap();
            settings.set(keys::AFR.as_str(), Value::Bool(true)).unwrap();
            std::fs::write(file, settings.to_json_string()).unwrap();
        },
        |_| {},
    );
    let app = &mut fixture.app;
    let props = Props::default();
    observe_props(app, props.clone());
    crate::device_settings::report(app, "tv", false, true);
    send(app, "device-signals", "display", display(1));
    start_summit_before_ready(app);
    let token = source_token(app, &props, Some("/c.m3u8"));
    send(app, "video-player", "state", json!({"state": "ready"}));
    step(app.wait_for("id:game-check >> text:Is this Red Valley – Summit?"));
    send(
        app,
        "video-player",
        "size",
        json!({"width": 1920, "height": 1080, "token": token}),
    );
    send(app, "video-player", "pacing", pacing(token, 50.0, 29.97));

    // The same 50 Hz candidate can switch after this dwell in the AFR
    // harness. While the game question owns input, even the notice waits.
    step(app.run_for(Duration::from_secs(7)));
    assert_eq!(requested(app, &props), None, "the game question owns input");
    assert!(!app.screen().matches("id:rate-match-notice").unwrap());
    assert!(app.screen().matches("id:game-check-later").unwrap());

    step(app.press_key("enter"));
    step(app.wait_for_gone("id:game-check", WAIT));
    step(app.wait_for("id:rate-match-notice"));
    step(app.run_for(Duration::from_millis(
        iptv_presentation::rate_match::NOTICE_MS,
    )));
    assert_eq!(requested(app, &props), Some(2));
    assert_eq!(source_token(app, &props, Some("/c.m3u8")), token);
}

#[test]
fn a_held_menu_press_survives_the_game_question_opening() {
    use crate::{AppHeadlessExt, headless::KeyPhase};
    use nsh_tv::RemoteKey;
    use std::time::Duration;

    let Some(home) = sports_home!() else { return };
    let server = streams();
    let mut fixture = launch_with_long_menu_details(home, &server);
    let app: &mut Headless = &mut fixture.app;
    start_summit_before_ready(app);

    iptv_app::use_remote_key_phases();
    step(app.remote_phase(RemoteKey::Menu, KeyPhase::Down));
    crate::cov_data_player::send(app, "state", serde_json::json!({"state": "ready"}));
    step(app.wait_for("id:game-check"));
    step(app.run_for(Duration::from_millis(600)));
    wait_text(app, "menu-title", OTHER_GAME);
    step(app.remote_phase(RemoteKey::Menu, KeyPhase::Up));
}

#[test]
fn a_covered_game_question_is_announced_when_it_becomes_visible() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let mut fixture = launch(&server, home, false, &[]);
    let app: &mut Headless = &mut fixture.app;
    let speech = record_announcements(app);
    let open_channels = |app: &mut Headless| {
        step(app.press_key("m"));
        step(app.press("id:play-bar-channels"));
        step(app.wait_for("id:channel-list >> text:/Local C/"));
    };
    start_summit_before_ready(app);
    open_channels(app);
    crate::cov_data_player::send(app, "state", serde_json::json!({"state": "ready"}));
    speech.wait(
        app,
        "playback of the unverified game was announced",
        WAIT,
        |texts| {
            texts
                .iter()
                .any(|text| text.starts_with("Now playing Red Valley versus Summit on "))
        },
    );
    let contains_question = |texts: &Vec<String>| {
        texts
            .iter()
            .any(|text| text.contains("Is this Red Valley versus Summit?"))
    };
    speech.never("covered question stays quiet", contains_question);
    assert!(!app.screen().matches("id:game-check").unwrap());
    step(app.back());
    step(app.wait_for("id:game-check"));
    speech.wait(
        app,
        "the revealed question was announced",
        WAIT,
        contains_question,
    );

    step(app.press_key("i"));
    step(app.wait_for("id:player-card >> text:Red Valley – Summit"));
    step(app.wait_for_gone("id:game-check", WAIT));
    step(app.back());
    step(app.wait_for("id:game-check"));
    speech.never("this question was already announced", |texts| {
        texts
            .iter()
            .filter(|text| text.contains("Is this Red Valley versus Summit?"))
            .count()
            > 1
    });
}

#[test]
fn a_passed_through_play_key_does_not_swallow_back_on_the_game_question() {
    use crate::{AppHeadlessExt, headless::KeyPhase};
    use nsh_tv::RemoteKey;

    let Some(home) = sports_home!() else { return };
    let server = streams();
    let mut fixture = launch(&server, home, false, &[]);
    let app = &mut fixture.app;
    ask_about_summit(app);
    iptv_app::use_remote_key_phases();
    step(app.remote_phase(RemoteKey::Back, KeyPhase::Down));
    step(app.raw_key_tap("MediaPlay"));
    step(app.remote_phase(RemoteKey::Back, KeyPhase::Up));
    step(app.back());
    step(app.wait_for_gone("id:game-check", WAIT));
    step(app.wait_for("id:game-unverified-tag"));
}

const PIN_PROMPT: &str = "id:parental-layer >> text:Enter parental PIN";

fn play_locked_summit(app: &mut Headless) {
    // Unlock via the guide. Both games become available while we stay on
    // protected channels, so the hub can start Lake City and the strip Summit.
    let before = iptv_app::player_opens(0);
    step(app.press("id:guide-ui >> label:/Local C/"));
    step(app.run_for(DELAY));
    unlock(app);
    crate::parental::wait_for_unlock(app);
    step(app.wait_for_gone(PIN_PROMPT, WAIT));
    wait_open(app, before);

    ask_about_summit(app);
    step(app.back());
    step(app.wait_for_gone("id:game-check", WAIT));
    wait_text(app, "game-unverified-tag", "Not verified");
}

fn leave_summit_and_try_right(app: &mut Headless) -> u64 {
    let before = iptv_app::player_opens(0);
    // Ch+ wraps to unblocked Local A, relocking Local C without forgetting
    // the game that played there. Right starts that game through a new PIN.
    step(app.press_key("up"));
    step(app.run_for(DELAY));
    wait_open(app, before);
    step(app.wait_for_gone("id:game-unverified-tag", WAIT));
    let opens = iptv_app::player_opens(0);
    step(app.press_key("right"));
    step(app.wait_for(PIN_PROMPT));
    assert_eq!(iptv_app::player_opens(0), opens);
    opens
}

fn resume_summit_after_pin(app: &mut Headless, before: u64) {
    unlock(app);
    crate::parental::wait_for_unlock(app);
    step(app.wait_for_gone(PIN_PROMPT, WAIT));
    wait_open(app, before);
    // Returning via Right keeps the unverified game without asking again.
    wait_text(app, "player-banner-game", OTHER_GAME);
    wait_text(app, "player-banner-where", "Live · Not verified");
    assert!(!app.screen().matches("id:game-check").unwrap());
}

#[test]
fn entering_the_pin_brings_back_the_unverified_game() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let mut fixture = launch(&server, home, false, &["Local B", "Local C"]);
    let app = &mut fixture.app;
    play_locked_summit(app);
    let opens = leave_summit_and_try_right(app);
    resume_summit_after_pin(app, opens);
}

#[test]
fn cancelling_the_game_pin_keeps_a_later_channel_change_game_free() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let mut fixture = launch(&server, home, false, &["Local B", "Local C"]);
    let app = &mut fixture.app;
    play_locked_summit(app);
    // First establish that Right can resume this remembered game through
    // its PIN. On the next identical return, choose Cancel instead.
    let opens = leave_summit_and_try_right(app);
    resume_summit_after_pin(app, opens);
    let opens = leave_summit_and_try_right(app);
    step(app.press("id:parental-cancel"));
    step(app.wait_for_gone(PIN_PROMPT, WAIT));
    assert_eq!(iptv_app::player_opens(0), opens);

    // Ch− reaches Local C as an ordinary channel and needs its own PIN.
    step(app.press_key("down"));
    step(app.run_for(DELAY));
    unlock(app);
    crate::parental::wait_for_unlock(app);
    step(app.wait_for_gone(PIN_PROMPT, WAIT));
    wait_open(app, opens);
    step(app.wait_for("id:player-banner >> text:/Local C/"));
    for selector in [
        "id:player-banner-game",
        "id:game-check",
        "id:game-unverified-tag",
    ] {
        assert!(!app.screen().matches(selector).unwrap(), "{selector}");
    }
}

#[test]
fn a_tv_game_keeps_its_watch_hints_at_least_sixteen_points() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let mut fixture = launch_prepared(
        home,
        &server,
        false,
        two_live_games(crate::support::now(), false),
        |path, _| {
            use iptv_settings::{KeyBinding, PressKind, Settings, Value, keys};
            let file = path.parent().unwrap().join("settings.json");
            let (mut settings, _) =
                Settings::from_json(&std::fs::read_to_string(&file).unwrap()).unwrap();
            settings
                .set(
                    keys::KEY_OVERRIDES.as_str(),
                    Value::KeyBindings(vec![KeyBinding::new(
                        Some("player"),
                        "ok",
                        PressKind::Long,
                        "play_pause",
                    )]),
                )
                .unwrap();
            std::fs::write(file, settings.to_json_string()).unwrap();
        },
        |_| {},
    );
    let app = &mut fixture.app;
    let font = |app: &Headless, selector| app.screen().span_style(selector).unwrap().font_size.0;

    let opens = watch_from_the_hub(app);
    wait_text(app, "player-banner-game", CURRENT_GAME);
    assert_eq!(
        texts(app, "player-banner-hint"),
        ["OK: play bar, with Live games"]
    );
    open_live_games(app);
    let strip = font(
        app,
        "id:recent-strip-games-summary >> text:Live games, then recently watched",
    );
    step(app.press_key("enter"));
    wait_open(app, opens);
    step(app.wait_for("id:game-check >> text:Is this Red Valley – Summit?"));
    let status = font(app, "id:game-check >> text:Local C · Not verified");
    let explanation = font(
        app,
        "id:game-check-explanation >> text:/^The guide names the matchup/",
    );

    step(app.back());
    wait_text(app, "game-unverified-tag", "Not verified");
    let tag = font(
        app,
        "id:player-top-bar >> id:game-unverified-tag >> text:Not verified",
    );
    step(app.press_key("i"));
    wait_text(app, "player-card-game", "Live");
    step(app.press_key("i"));
    wait_text(app, "menu-title", OTHER_GAME);
    step(app.wait_for("id:menu-hint"));
    let panel = font(app, "id:menu-hint >> text:/^OK/");

    let hints = [
        ("Live games strip summary", strip),
        ("Game question status", status),
        ("Game question explanation", explanation),
        ("Unverified game tag", tag),
        ("Program details hint", panel),
    ];
    assert!(hints.iter().all(|(_, points)| *points >= 16.0), "{hints:?}");
}

#[test]
fn hide_scores_updates_the_visible_confirmation() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let playlist = home.path().join("synthetic.m3u");
    let mut fixture = launch_prepared(
        home,
        &server,
        false,
        two_candidates(crate::support::now()),
        |path, source| {
            let channels =
                iptv_providers::m3u::parse_m3u(&std::fs::read_to_string(playlist).unwrap());
            crate::isolated::open_database(path)
                .unwrap()
                .rename_channel(
                    source,
                    &channels.channels.items[0].id,
                    Some("Local A 24-17"),
                )
                .unwrap();
        },
        |config| {
            config.environment.idiom = nsh_core::platform::Idiom::Pad;
            config.environment.os = nsh_core::platform::Os::Android;
        },
    );
    let app = &mut fixture.app;
    open_rail_item(app, "Sports hub");
    wait_text(app, "sports-focused-event", CURRENT_GAME);
    step(app.press("role:button[Show scores]"));
    step(app.wait_for("role:button[Hide scores]"));
    step(app.long_press("id:sports-game >> text:Red Valley – Summit >> nth=0"));
    wait_panel_title(app, OTHER_GAME);
    let before = iptv_app::player_opens(0);
    step(app.press("id:menu-panel >> role:menuitem[/^Local A 24-17/]"));
    wait_open(app, before);
    step(app.wait_for("id:game-check-yes"));
    step(app.press("id:game-check-yes"));
    let scored = "id:app-notice >> text:/Saved on this device:.*24-17/";
    step(app.wait_for(scored));
    step(app.back());
    step(app.wait_for("role:button[Hide scores]"));
    step(app.press("role:button[Hide scores]"));
    step(app.wait_for("role:button[Show scores]"));
    step(app.wait_for_gone(scored, WAIT));
    step(app.wait_for("id:app-notice >> text:/^Saved on this device:/"));
}

#[test]
fn a_candidate_switch_explains_yes_and_labels_the_other_channel() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let mut fixture = launch_prepared(
        home,
        &server,
        false,
        two_candidates(crate::support::now()),
        |_, _| {},
        |config| {
            config.environment.idiom = nsh_core::platform::Idiom::Pad;
            config.environment.os = nsh_core::platform::Os::Android;
        },
    );
    let app = &mut fixture.app;
    open_candidate_panel(app);
    // The guide can publish the two equally plausible listings in either
    // order. Start with the first candidate so the other remains available.
    let first_row = "id:menu-panel >> role:menuitem[/^Local [AC] ·/] >> nth=0";
    let first = app
        .screen()
        .accessibility(Some(first_row))
        .unwrap()
        .unwrap()
        .name;
    let other = if first.starts_with("Local A") {
        "Local C"
    } else {
        "Local A"
    };
    let opens = iptv_app::player_opens(0);
    step(app.press(first_row));
    wait_open(app, opens);
    step(app.wait_for(&format!("id:game-check-no >> text:Try {other}")));
    step(app.wait_for(
        "id:game-check >> text:Yes saves this channel for this game on this device. You can undo it.",
    ));
    let opens = iptv_app::player_opens(0);
    step(app.press("id:game-check-no"));
    wait_open(app, opens);
    step(app.wait_for("id:game-check-no >> text:No, it isn't"));
    step(app.wait_for(&format!("id:game-check >> text:{other} · Not verified")));
    step(app.press("id:game-check-yes"));
    step(app.wait_for("id:app-notice >> text:/^Saved on this device:/"));
}

#[test]
fn large_text_keeps_channel_labels_and_evidence_inside_their_rows() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let mut fixture = launch_prepared(
        home,
        &server,
        false,
        two_candidates(crate::support::now()),
        |_, _| {},
        |config| {
            config.environment.idiom = nsh_core::platform::Idiom::Pad;
            config.environment.os = nsh_core::platform::Os::Android;
            config.environment.font_scale = 1.3;
        },
    );
    let app = &mut fixture.app;
    open_candidate_panel(app);
    for words in ["Local A", "Local C"] {
        let selector = format!("id:menu-panel >> role:menuitem[/^{words}.*Not verified$/]");
        step(app.wait_for(&selector));
        let row = app.screen().layout(&selector).unwrap().unwrap().bounds;
        for label in [
            format!("{selector} >> text:{words}"),
            format!("{selector} >> text:/^Guide says/"),
        ] {
            let id = app.screen().id(&label).unwrap();
            let node = app
                .screen()
                .layout_nodes()
                .into_iter()
                .find(|node| node.id == id)
                .unwrap();
            assert_eq!(node.text.unwrap().text.max_lines, 1, "{label}");
            assert!(node.bounds.origin.y.0 >= row.origin.y.0, "{label}");
            assert!(
                node.bounds.origin.y.0 + node.bounds.size.height.0
                    <= row.origin.y.0 + row.size.height.0,
                "{label} overlaps the next row"
            );
        }
    }
}

#[test]
fn the_game_panel_exposes_static_headings_and_hides_the_hub() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let mut fixture = launch(&server, home, false, &[]);
    let app = &mut fixture.app;
    open_rail_item(app, "Sports hub");
    let game = "id:sports-game >> text:Red Valley – Summit >> nth=0";
    step(app.long_press(game));
    wait_text(app, "menu-title", OTHER_GAME);
    let heading = "role:header[Where to watch]";
    step(app.wait_for(heading));
    for selector in [heading, "role:header[More]"] {
        assert!(app.screen().matches(selector).unwrap());
        assert_eq!(
            app.screen().press_target(selector).unwrap(),
            None,
            "{selector}"
        );
    }
    assert!(
        app.screen()
            .accessibility(Some("id:sports-screen"))
            .unwrap()
            .is_none()
    );
    step(app.back());
    step(app.wait_for_gone("id:menu-title", WAIT));
    assert!(
        app.screen()
            .accessibility(Some("id:sports-screen"))
            .unwrap()
            .is_some()
    );
}

#[test]
fn a_stray_ok_on_the_unverified_game_card_saves_nothing() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let mut fixture = launch(&server, home, false, &[]);
    let app = &mut fixture.app;
    let opens = ask_about_summit(app);
    assert!(
        app.screen()
            .accessibility(Some("id:game-check"))
            .unwrap()
            .is_some()
    );
    assert!(
        app.screen()
            .accessibility(Some("id:video"))
            .unwrap()
            .is_none()
    );
    // OK lands on Not sure yet: the card hides, nothing is saved, the
    // video keeps playing and the tag stays.
    step(app.press_key("enter"));
    step(app.wait_for_gone("id:game-check", WAIT));
    wait_text(app, "game-unverified-tag", "Not verified");
    assert_eq!(iptv_app::player_opens(0), opens);
    assert!(
        app.screen()
            .accessibility(Some("id:video"))
            .unwrap()
            .is_some()
    );
    step(app.press_key("i"));
    wait_text(app, "player-card-game", "Live");
}

#[test]
fn desktop_pointer_can_answer_a_game_question_without_raising_the_play_bar() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let mut fixture = launch(&server, home, false, &[]);
    let app = &mut fixture.app;
    ask_about_summit(app);
    step(app.set_environment("desktop with a mouse", |env| {
        env.idiom = nsh_core::platform::Idiom::Desktop;
        env.os = nsh_core::platform::Os::Linux;
    }));
    step(app.set_viewport(nsh_core::Size::new(
        nsh_core::prelude::px(1280.0),
        nsh_core::prelude::px(720.0),
    )));
    step(app.hover("id:game-check-yes"));
    app.settle();
    assert!(!app.screen().matches("id:play-bar-layer").unwrap());
    step(app.press("id:game-check-yes"));
    step(app.wait_for("id:app-notice >> text:/^Saved on this device:/"));
    step(app.wait_for_gone("id:game-check", WAIT));
    step(app.run_for(std::time::Duration::from_millis(300)));
    step(app.hover("label:Video"));
    step(app.wait_for("id:play-bar-play-pause"));
}

#[test]
fn a_third_info_press_closes_sports_program_details() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let mut fixture = launch(&server, home, true, &[]);
    let app = &mut fixture.app;
    watch_from_the_hub(app);
    step(app.press_key("i"));
    wait_text(app, "player-card-game", "Live · On your channels");
    step(app.press_key("i"));
    wait_text(app, "menu-title", CURRENT_GAME);
    step(app.press_key("i"));
    step(app.wait_for_gone("id:menu-title", WAIT));
}

/// The game's panel over full-screen video is not a hub: Escape and the
/// info key close it, no hub appears under it, and it opens again.
#[test]
fn a_game_panel_over_playback_closes_by_escape_and_by_the_info_key_and_opens_again() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let mut fixture = launch(&server, home, true, &[]);
    let app = &mut fixture.app;
    watch_from_the_hub(app);
    step(app.press_key("i"));
    wait_text(app, "player-card-game", "Live · On your channels");
    for closing in ["Escape", "the info key", "Escape again"] {
        step(app.press_key("i"));
        wait_text(app, "menu-title", CURRENT_GAME);
        step(app.press_key(if closing == "the info key" {
            "i"
        } else {
            "escape"
        }));
        step(app.wait_for_gone("id:menu-title", WAIT));
        assert!(
            !app.screen().matches("id:sports-screen").unwrap(),
            "after {closing}: no hub is left behind the video"
        );
    }
}

#[test]
fn a_remapped_key_toggles_sports_program_details() {
    use crate::AppHeadlessExt;
    use iptv_settings::{KeyBinding, PressKind, Settings, Value, keys};
    use nsh_tv::RemoteKey;

    let Some(home) = sports_home!() else { return };
    iptv_app::use_remote_key_phases();
    let server = streams();
    let mut fixture = launch_prepared(
        home,
        &server,
        false,
        two_live_games(crate::support::now(), true),
        |path, _| {
            let file = path.with_file_name("settings.json");
            let (mut settings, _) =
                Settings::from_json(&std::fs::read_to_string(&file).unwrap()).unwrap();
            settings
                .set(
                    keys::KEY_OVERRIDES.as_str(),
                    Value::KeyBindings(vec![KeyBinding::new(
                        Some("player"),
                        "record",
                        PressKind::Short,
                        "show_details",
                    )]),
                )
                .unwrap();
            std::fs::write(file, settings.to_json_string()).unwrap();
        },
        |_| {},
    );
    let app: &mut Headless = &mut fixture.app;
    let before = iptv_app::player_opens(0);
    open_rail_item(app, "Sports hub");
    wait_text(app, "sports-focused-event", CURRENT_GAME);
    step(app.remote_tap(RemoteKey::Ok));
    step(app.run_for(DELAY));
    wait_open(app, before);
    step(app.press("id:sports-preview"));
    step(app.wait_for_gone("id:sports-screen", WAIT));
    step(app.remote_tap(RemoteKey::Record));
    wait_text(app, "menu-title", CURRENT_GAME);
    step(app.remote_tap(RemoteKey::Record));
    step(app.wait_for_gone("id:menu-title", WAIT));
}

#[test]
fn back_hides_the_unverified_game_card_and_keeps_the_tag() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let mut fixture = launch(&server, home, false, &[]);
    let app = &mut fixture.app;
    let opens = ask_about_summit(app);
    step(app.back());
    step(app.wait_for_gone("id:game-check", WAIT));
    wait_text(app, "game-unverified-tag", "Not verified");
    assert!(!app.screen().matches("id:sports-screen").unwrap());
    assert_eq!(iptv_app::player_opens(0), opens);

    step(app.press_key("enter"));
    step(app.wait_for("id:play-bar-play-pause"));
    step(app.press("id:play-bar-play-pause"));
    step(app.wait_for("id:play-bar-layer >> text:PAUSED"));
    step(app.wait_for("id:play-bar-layer >> text:NOT VERIFIED"));
}

#[test]
fn yes_saves_the_game_on_this_tv_with_undo() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let mut fixture = launch(&server, home, false, &[]);
    let app = &mut fixture.app;
    let opens = ask_about_summit(app);
    step(app.press_key("right"));
    step(app.press_key("enter"));
    step(app.wait_for_gone("id:game-check", WAIT));
    step(app.wait_for(
        "text:Saved on this TV: Red Valley – Summit is on Local C. Undo it in Program details.",
    ));
    assert!(!app.screen().matches("id:game-unverified-tag").unwrap());
    assert_eq!(iptv_app::player_opens(0), opens, "the video keeps playing");
    // Undo takes the answer back.
    step(app.press("role:button[Undo]"));
    wait_text(app, "game-unverified-tag", "Not verified");
}

#[test]
fn exhausting_candidates_offers_live_games_without_switching_or_taking_focus() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let mut fixture = launch(&server, home, false, &[]);
    let app = &mut fixture.app;
    let opens = ask_about_summit(app);
    // Local C is the only candidate.
    assert!(
        app.screen()
            .matches("id:game-check-no >> text:No, it isn't")
            .unwrap()
    );
    step(app.press_key("right"));
    step(app.press_key("right"));
    step(app.press_key("enter"));
    step(app.wait_for(
        "id:toast-bubble >> text:None of these channels is showing this game. Your provider may not carry it.",
    ));
    let action = "id:toast-bubble >> role:button[Live games]";
    step(app.wait_for(action));
    assert!(!app.screen().accessibility_state(action).unwrap().selected);
    assert!(!app.screen().matches("id:game-check").unwrap());
    assert_eq!(iptv_app::player_opens(0), opens);

    // Reopen the same question while the notice's normal timer is still live.
    step(app.back());
    let game = "id:sports-game >> text:Red Valley – Summit >> nth=0";
    step(app.wait_for(game));
    step(app.long_press(game));
    let candidate = "id:menu-panel >> role:menuitem[/^Local C ·/]";
    step(app.wait_for(candidate));
    let before_reopen = iptv_app::player_opens(0);
    step(app.press(candidate));
    wait_open(app, before_reopen);
    step(app.wait_for("id:game-check"));
    assert!(
        app.screen()
            .accessibility(Some("id:app-notice"))
            .unwrap()
            .is_none()
    );
    assert!(!app.screen().matches(action).unwrap());
    step(app.press_key("enter"));
    step(app.wait_for_gone("id:game-check", WAIT));
    step(app.wait_for(action));
    let opens = iptv_app::player_opens(0);

    // TV OK still acts on the video while the notice is actionable.
    step(app.press_key("enter"));
    step(app.wait_for("id:play-bar-live-games"));
    assert!(!app.screen().matches("id:recent-strip-hub").unwrap());
    step(app.press(action));
    step(app.wait_for("id:recent-strip-hub"));
    step(app.wait_for_gone(action, WAIT));
    step(app.back());
    step(app.wait_for_gone("id:recent-strip-hub", WAIT));
    assert_eq!(iptv_app::player_opens(0), opens);
}

/// After a Yes, the game's details (Info again) are its game panel: the
/// channel reads Confirmed by you and its options can take the Yes back.
#[test]
fn program_details_open_the_game_panel_where_channel_options_take_a_yes_back() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let mut fixture = launch(&server, home, false, &[]);
    let app = &mut fixture.app;
    ask_about_summit(app);
    step(app.press_key("right"));
    step(app.press_key("enter"));
    step(app.wait_for_gone("id:game-check", WAIT));
    step(app.press_key("i"));
    wait_text(app, "player-card-game", "Live · Confirmed on this TV");
    step(app.press_key("i"));
    wait_text(app, "menu-title", OTHER_GAME);
    let confirmed = "id:menu-panel >> role:menuitem[/^Local C.*Confirmed by you$/]";
    step(app.wait_for(confirmed));
    let forget = "id:menu-panel >> role:menuitem[Forget my answer]";
    step(app.press_key("m"));
    step(app.wait_for(forget));
    step(app.back());
    step(app.wait_for(confirmed));
    step(app.long_press(confirmed));
    step(app.press(forget));
    step(app.wait_for("id:menu-panel >> role:menuitem[/^Local C.*Not verified$/]"));
    assert!(!app.screen().matches(confirmed).unwrap());
}

#[test]
fn program_details_from_the_play_bar_keep_the_panel_clear() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let mut fixture = launch(&server, home, false, &[]);
    let app = &mut fixture.app;
    step(app.set_viewport(nsh_core::Size::new(
        nsh_core::prelude::px(960.0),
        nsh_core::prelude::px(540.0),
    )));
    ask_about_summit(app);
    step(app.press_key("right"));
    step(app.press_key("enter"));
    step(app.wait_for_gone("id:game-check", WAIT));
    step(app.wait_for("id:app-notice >> text:/^Saved on this TV:/"));

    step(app.press_key("enter"));
    step(app.press_key("right"));
    step(app.press_key("right"));
    step(app.press_key("enter"));
    wait_text(app, "menu-title", OTHER_GAME);
    let bounds = |app: &Headless, id| {
        app.screen()
            .layout_nodes()
            .into_iter()
            .find(|node| !node.hidden && node.test_id.as_deref() == Some(id))
            .unwrap_or_else(|| panic!("missing {id}"))
            .bounds
    };
    let bar_open = app.screen().matches("id:play-bar-details").unwrap();
    for rtl in [false, true] {
        step(app.set_environment("panel direction", move |env| env.rtl = rtl));
        app.settle();
        let notice = bounds(app, "toast-bubble");
        let panel = bounds(app, "menu-panel");
        let clear = if rtl {
            panel.origin.x.0 + panel.size.width.0 <= notice.origin.x.0
        } else {
            notice.origin.x.0 + notice.size.width.0 <= panel.origin.x.0
        };
        assert!(
            !bar_open && clear,
            "rtl={rtl}, play bar visible: {bar_open}, notice: {notice:?}, panel: {panel:?}",
        );
    }
}

/// A start that never played leaves nothing behind, and a channel reached
/// another way (Ch±) plays as a channel: the unverified game it showed is
/// forgotten, so neither the card nor the tag comes back with it.
#[test]
fn a_channel_reached_another_way_drops_its_unverified_game() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let mut fixture = launch(&server, home, false, &[]);
    let app = &mut fixture.app;
    ask_about_summit(app);
    step(app.back());
    step(app.wait_for_gone("id:game-check", WAIT));
    wait_text(app, "game-unverified-tag", "Not verified");
    // Right: the verified game on Local B, as a game.
    let opens = iptv_app::player_opens(0);
    step(app.press_key("right"));
    wait_open(app, opens);
    wait_text(app, "player-banner-game", CURRENT_GAME);
    // Right again: Local C, the unverified game's channel, keeps its game
    // without asking again (the previous channel is the game's own path).
    let opens = iptv_app::player_opens(0);
    step(app.press_key("right"));
    wait_open(app, opens);
    wait_text(app, "player-banner-where", "Live · Not verified");
    assert!(!app.screen().matches("id:game-check").unwrap());
    // Up then Down (Ch+ then Ch−) reaches Local C another way: a channel.
    for key in ["up", "down"] {
        let opens = iptv_app::player_opens(0);
        step(app.press_key(key));
        // Ch± waits the guide's switch delay, as zapping does.
        step(app.run_for(DELAY));
        wait_open(app, opens);
    }
    step(app.wait_for("id:player-banner >> text:/Local C/"));
    step(app.wait_for_gone("id:game-unverified-tag", WAIT));
    assert!(!app.screen().matches("id:game-check").unwrap());
    assert!(!app.screen().matches("id:player-banner-game").unwrap());
}

#[test]
fn the_game_question_keeps_playback_controls_hidden() {
    use crate::AppHeadlessExt;
    use nsh_tv::RemoteKey;

    let Some(home) = sports_home!() else { return };
    let server = streams();
    let mut fixture = launch(&server, home, false, &[]);
    let app = &mut fixture.app;
    ask_about_summit(app);
    step(app.remote_tap(RemoteKey::Menu));
    assert!(app.screen().matches("id:game-check").unwrap());
    assert!(!app.screen().matches("id:play-bar-layer").unwrap());

    step(app.back());
    step(app.wait_for_gone("id:game-check", WAIT));
    step(app.remote_tap(RemoteKey::Menu));
    step(app.wait_for("id:play-bar-live-games"));
    step(app.press_key("left"));
    assert!(!app.screen().matches("id:game-check").unwrap());
    step(app.back());
    step(app.wait_for_gone("id:play-bar-live-games", WAIT));
    assert!(!app.screen().matches("id:game-check").unwrap());
}

#[test]
fn portrait_game_question_stacks_answers_and_keeps_the_play_bar_hidden() {
    use crate::AppHeadlessExt;
    use nsh_core::{
        Size,
        platform::{Idiom, Os},
        prelude::px,
    };
    use nsh_tv::RemoteKey;

    let Some(home) = sports_home!() else { return };
    iptv_app::use_remote_key_phases();
    let server = streams();
    let guide = two_candidates(crate::support::now());
    let mut fixture = launch_prepared(home, &server, false, guide, |_, _| {}, |_| {});
    let app: &mut Headless = &mut fixture.app;
    open_candidate_panel(app);
    let opens = iptv_app::player_opens(0);
    step(app.press("id:menu-panel >> role:menuitem[/^Local C ·/]"));
    wait_open(app, opens);
    step(app.wait_for(&format!("id:game-check >> text:Is this {OTHER_GAME}?")));
    step(app.set_environment("portrait Android tablet", |env| {
        env.idiom = Idiom::Pad;
        env.os = Os::Android;
        env.font_scale = 1.3;
    }));
    step(app.set_viewport(Size::new(px(800.0), px(1280.0))));
    step(app.press("id:video"));
    assert!(!app.screen().matches("id:play-bar-layer").unwrap());

    let bounds = |id: &str| {
        app.screen()
            .layout_nodes()
            .into_iter()
            .find(|node| !node.hidden && node.test_id.as_deref() == Some(id))
            .unwrap()
            .bounds
    };
    let [later, yes, no] = ["game-check-later", "game-check-yes", "game-check-no"].map(bounds);
    let row = bounds("game-check-buttons");
    assert!(later.origin.y < yes.origin.y && yes.origin.y < no.origin.y);
    for answer in [later, yes, no] {
        assert_eq!(answer.origin.x, row.origin.x);
        assert_eq!(answer.size.width, row.size.width);
    }

    for key in [RemoteKey::Down, RemoteKey::Up, RemoteKey::Down] {
        step(app.remote_tap(key));
        assert!(!app.screen().matches("id:play-bar-layer").unwrap());
    }
    step(app.remote_tap(RemoteKey::Ok));
    step(app.wait_for("id:app-notice >> text:/^Saved on this device:/"));
}

#[test]
fn an_overlapping_guide_listing_explains_the_question_without_repeating_the_matchup() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let now = crate::support::now().div_euclid(60) * 60;
    let start = iptv_epg::format_xmltv_time(now + 1_800);
    let stop = iptv_epg::format_xmltv_time(now + 6_000);
    let overlap = format!(
        "<programme channel=\"c\" start=\"{start}\" stop=\"{stop}\">\
         <title>Generated postgame</title></programme>"
    );
    let guide = two_live_games(now, true).replace("</tv>", &format!("{overlap}</tv>"));
    let mut fixture = launch_prepared(home, &server, false, guide, |_, _| {}, |_| {});
    let app: &mut Headless = &mut fixture.app;
    ask_about_summit(app);
    step(app.wait_for("id:game-check >> text:Two guide listings overlap on this channel."));
    assert!(
        !app.screen()
            .matches(&format!("id:game-check >> text:/{OTHER_GUIDE_TITLE}/"))
            .unwrap()
    );
}

#[test]
fn a_channel_list_retires_the_banner_and_stays_clear_when_playback_changes() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let mut fixture = launch(&server, home, true, &[]);
    let app = &mut fixture.app;
    let opens = watch_from_the_hub(app);
    wait_text(app, "player-banner-game", CURRENT_GAME);
    step(app.press_key("left"));
    step(app.wait_for("id:channel-list >> text:/Local B/"));
    step(app.wait_for_gone("id:player-banner-game", WAIT));

    step(app.back());
    open_live_games(app);
    step(app.press_key("enter"));
    step(app.wait_outside("the next game is opening", WAIT, || {
        iptv_app::player_opens(0) > opens
    }));
    step(app.press_key("left"));
    step(
        app.wait_until("the channel list has focus", WAIT, |screen| {
            screen
                .accessibility(Some("id:channel-list"))
                .unwrap()
                .is_some()
        }),
    );
    wait_open(app, opens);
    step(app.wait_for("id:channel-list >> text:/Local C.*▶/"));
    assert!(
        app.screen()
            .accessibility(Some("id:channel-list"))
            .unwrap()
            .is_some()
    );
    assert!(!app.screen().matches("id:player-banner").unwrap());
}

#[test]
fn sports_info_wraps_the_title_and_lists_the_channel_once() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let mut fixture = launch(&server, home, false, &[]);
    let app = &mut fixture.app;
    let opens = watch_from_the_hub(app);
    wait_text(app, "player-banner-game", CURRENT_GAME);
    let title = app
        .screen()
        .layout_nodes()
        .into_iter()
        .find(|node| node.test_id.as_deref() == Some("player-banner-game"))
        .unwrap();
    assert_eq!(title.text.unwrap().text.max_lines, 2);
    wait_text(app, "player-banner-channel", "Local B");
    wait_text(app, "player-banner-where", "Live · On your channels");

    open_live_games(app);
    step(app.press_key("enter"));
    wait_open(app, opens);
    step(app.wait_for("id:game-check"));
    step(app.back());
    step(app.press_key("i"));
    step(app.wait_for("id:player-top-bar >> id:game-unverified-tag"));
    wait_text(app, "player-card-title", OTHER_GAME);
    assert_eq!(
        app.screen()
            .count("id:player-card >> text:/Local C/")
            .unwrap(),
        1
    );
    let title = app
        .screen()
        .layout_nodes()
        .into_iter()
        .find(|node| node.test_id.as_deref() == Some("player-card-title"))
        .unwrap();
    assert_eq!(title.text.unwrap().text.max_lines, 2);
    assert!(
        !app.screen()
            .matches("id:player-card >> text:/^Next/")
            .unwrap()
    );
}

#[test]
fn portrait_sports_play_bar_fits_both_team_names_and_keeps_the_channel_number() {
    use nsh_core::{
        Size,
        platform::{Idiom, Os},
        prelude::px,
    };

    let Some(home) = sports_home!() else { return };
    let server = streams();
    let now = crate::support::now().div_euclid(60) * 60;
    let start = iptv_epg::format_xmltv_time(now + 3_600);
    let stop = iptv_epg::format_xmltv_time(now + 7_200);
    let next = format!(
        "<programme channel=\"b\" start=\"{start}\" stop=\"{stop}\">\
         <title>Generated postgame</title></programme>"
    );
    let guide = two_live_games(now, true).replace("</tv>", &format!("{next}</tv>"));
    let mut fixture = launch_prepared(home, &server, false, guide, |_, _| {}, |_| {});
    let app: &mut Headless = &mut fixture.app;
    watch_from_the_hub(app);
    step(app.set_environment("portrait Android tablet", |env| {
        env.idiom = Idiom::Pad;
        env.os = Os::Android;
        env.font_scale = 1.3;
    }));
    step(app.set_viewport(Size::new(px(650.0), px(1000.0))));
    step(app.press("id:video"));
    wait_text(app, "play-bar-live-games-label", "Live games");
    assert_eq!(texts(app, "bar-channel-number"), ["2"]);
    assert_eq!(texts(app, "bar-channel-name"), ["Local B"]);
    wait_text(app, "bar-title", CURRENT_GAME);
    assert!(!app.screen().matches("id:bar-next").unwrap());

    step(app.set_viewport(Size::new(px(800.0), px(1280.0))));
    step(app.wait_for("id:bar-next"));
    assert!(texts(app, "bar-next")[0].ends_with("Generated postgame"));
    assert_eq!(texts(app, "bar-channel-number"), ["2"]);
    wait_text(app, "bar-title", CURRENT_GAME);
}

/// Stopped, then the same game again on the channel that played last: it
/// starts as the game, full screen with its question, not as a bare
/// channel.
#[test]
fn a_game_started_again_on_the_last_channel_is_the_game() {
    use crate::AppHeadlessExt;
    use crate::headless::KeyPhase;
    use nsh_tv::RemoteKey;
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let mut fixture = launch(&server, home, false, &[]);
    let app = &mut fixture.app;
    ask_about_summit(app);
    step(app.back());
    step(app.wait_for_gone("id:game-check", WAIT));
    // Long Back stops playback.
    iptv_app::use_remote_key_phases();
    step(app.remote_phase(RemoteKey::Back, KeyPhase::Down));
    step(app.run_for(std::time::Duration::from_millis(900)));
    step(app.remote_phase(RemoteKey::Back, KeyPhase::Up));
    step(app.run_for(std::time::Duration::from_millis(100)));
    assert!(!iptv_app::player_has_source(0));
    if !app.screen().matches("id:sports-screen").unwrap() {
        open_rail_item(app, "Sports hub");
    }
    for _ in 0..4 {
        if texts(app, "sports-focused-event") == [OTHER_GAME] {
            break;
        }
        step(app.remote_tap(RemoteKey::Down));
    }
    wait_text(app, "sports-focused-event", OTHER_GAME);
    step(app.remote_tap(RemoteKey::Menu));
    wait_text(app, "menu-title", OTHER_GAME);
    let before = iptv_app::player_opens(0);
    step(app.press("id:menu-panel >> role:menuitem[/^Local C/]"));
    wait_open(app, before);
    step(app.wait_for("id:game-check"));
    assert!(!app.screen().matches("id:sports-screen").unwrap());
}

/// A verified game's channel reached another way (Ch± away and back)
/// keeps its game while the guide still verifies it there.
#[test]
fn a_verified_game_stays_with_its_channel_reached_another_way() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let mut fixture = launch(&server, home, true, &[]);
    let app = &mut fixture.app;
    watch_from_the_hub(app);
    wait_text(app, "player-banner-game", CURRENT_GAME);
    for key in ["up", "down"] {
        let opens = iptv_app::player_opens(0);
        step(app.press_key(key));
        step(app.run_for(DELAY));
        wait_open(app, opens);
    }
    step(app.wait_for("id:player-banner >> text:/Local B/"));
    wait_text(app, "player-banner-game", CURRENT_GAME);
}

#[test]
fn the_missing_channel_opens_a_sports_guide_and_asks_before_confirming() {
    fn here() {}
    play_from_the_sports_guide(
        std::any::type_name_of_val(&here),
        false,
        GuideListings::Basketball,
    );
}

#[test]
fn replay_from_the_sports_guide_program_menu_asks_before_confirming() {
    fn here() {}
    play_from_the_sports_guide(
        std::any::type_name_of_val(&here),
        true,
        GuideListings::Basketball,
    );
}

#[test]
fn the_game_guide_explains_when_it_falls_back_to_other_sports() {
    fn here() {}
    play_from_the_sports_guide(
        std::any::type_name_of_val(&here),
        false,
        GuideListings::OtherSport,
    );
}

#[test]
fn the_game_guide_explains_when_no_sport_is_airing() {
    fn here() {}
    play_from_the_sports_guide(
        std::any::type_name_of_val(&here),
        false,
        GuideListings::Empty,
    );
}

#[test]
fn replay_privacy_on_initial_failure_from_the_sports_guide() {
    fn here() {}
    play_from_the_sports_guide(
        std::any::type_name_of_val(&here),
        true,
        GuideListings::ScoredRetry,
    );
}

/// Today's behaviour (logic plan L-032): the game guide's list drops hidden
/// rows only, so a channel blocked while it is open stays listed, and choosing
/// it is refused.
#[test]
fn a_channel_blocked_in_the_game_guide_stays_listed_and_choosing_it_is_refused() {
    fn here() {}
    play_from_the_sports_guide(
        std::any::type_name_of_val(&here),
        false,
        GuideListings::BlockedAfterOpening,
    );
}

#[derive(Clone, Copy)]
enum GuideListings {
    BlockedAfterOpening,
    Basketball,
    ScoredRetry,
    OtherSport,
    Empty,
}

fn play_from_the_sports_guide(test: &str, archive: bool, listings: GuideListings) {
    let Some(home) = crate::isolated::run_with_env(
        test,
        &[
            ("PATINA_SPORTS_HUB", "1"),
            ("PATINA_TEST_SPORTS_FIXTURES", "1"),
        ],
    ) else {
        return;
    };
    let server = streams();
    let now = crate::support::now().div_euclid(60) * 60;
    let clock = iptv_epg::format_xmltv_time;
    let retry = matches!(listings, GuideListings::ScoredRetry);
    let basketball = matches!(
        listings,
        GuideListings::Basketball | GuideListings::ScoredRetry | GuideListings::BlockedAfterOpening
    );
    let playlist = home.path().join("synthetic.m3u");
    let guide = iptv_app::generated_sports_guide(now)
        .replace(
            "Northport vs Lake City</title><category>NBA",
            if basketball {
                "NBA Basketball</title><category>Sports"
            } else {
                "Generated local news</title><category>News"
            },
        )
        .replace(
            "Generated live</title><category>News",
            if matches!(listings, GuideListings::Empty) {
                "Generated live</title><category>News"
            } else {
                "Tennis Classics</title><category>Tennis"
            },
        )
        .replace(
            &format!("channel=\"a\" start=\"{}\"", clock(now - 1_800)),
            &format!("channel=\"a\" start=\"{}\"", clock(now - 60)),
        )
        .replace(
            &format!("channel=\"c\" start=\"{}\"", clock(now + 3_600)),
            &format!("channel=\"c\" start=\"{}\"", clock(now + 1_800)),
        )
        .replace(
            "</tv>",
            &format!(
                "<programme channel=\"a\" start=\"{}\" stop=\"{}\">\
                 <title>Basketball rewind</title><category>Basketball</category></programme>\
                 <programme channel=\"c\" start=\"{}\" stop=\"{}\">\
                 <title>Generated live</title><category>News</category></programme></tv>",
                clock(now - 1_800),
                clock(now - 60),
                clock(now - 1_800),
                clock(now + 1_800),
            ),
        );
    let mut fixture = launch_prepared(
        home,
        &server,
        archive,
        guide,
        |path, source| {
            if retry {
                let parsed =
                    iptv_providers::m3u::parse_m3u(&std::fs::read_to_string(playlist).unwrap());
                crate::isolated::open_database(path)
                    .unwrap()
                    .rename_channel(source, &parsed.channels.items[1].id, Some("Local B 2:1"))
                    .unwrap();
            }
            let file = path.parent().unwrap().join("settings.json");
            let (mut settings, _) =
                iptv_settings::Settings::from_json(&std::fs::read_to_string(&file).unwrap())
                    .unwrap();
            settings
                .set("guide.espn_fixtures", iptv_settings::Value::Bool(true))
                .unwrap();
            std::fs::write(file, settings.to_json_string()).unwrap();
        },
        |config| {
            if matches!(listings, GuideListings::Empty) {
                config.viewport =
                    nsh_core::Size::new(nsh_core::prelude::px(960.0), nsh_core::prelude::px(540.0));
                config.environment.font_scale = 1.3;
            }
        },
    );
    let app = &mut fixture.app;
    open_rail_item(app, "Sports hub");
    if retry {
        wait_text(app, "sports-focused-event", CURRENT_GAME);
        step(app.press("role:button[Show scores]"));
        step(app.wait_for("role:button[Hide scores]"));
    }
    step(app.long_press("id:sports-timeline >> role:cell[/^Northport – Lake City ·/] >> nth=0"));
    let look = "role:menuitem[/^Look for it: Basketball on your channels at /]";
    step(app.wait_for(look));
    // Pointer input focused this fixture. Reopen it with Menu to check remote focus.
    step(app.press_key("m"));
    step(app.wait_for_gone(look, WAIT));
    step(app.press_key("m"));
    step(app.wait_for(look));
    assert!(app.screen().accessibility_state(look).unwrap().selected);
    if matches!(listings, GuideListings::Empty) {
        use nsh_core::{ApproxTextEngine, TextEngine, prelude::px};
        let screen = app.screen();
        let row = screen.layout(look).unwrap().unwrap().bounds;
        let id = screen
            .id(&format!("{look} >> text:/^Look for it:/"))
            .unwrap();
        let text = screen
            .layout_nodes()
            .into_iter()
            .find(|node| node.id == id)
            .unwrap()
            .text
            .unwrap();
        let measured = ApproxTextEngine.measure(
            &ApproxTextEngine.prepare(&text.text),
            Some(text.content.size.width),
        );
        assert!(
            text.content.origin.y + measured.height <= row.origin.y + row.size.height + px(1.0)
        );
    }
    step(app.press_key("enter"));
    wait_text(app, "guide-game-title", CURRENT_GAME);
    let listing = "id:guide-ui >> role:cell[/NBA Basketball/]";
    match listings {
        GuideListings::Basketball
        | GuideListings::ScoredRetry
        | GuideListings::BlockedAfterOpening => {
            step(app.wait_for(listing));
            assert!(app.screen().accessibility_state(listing).unwrap().selected);
            assert!(!app.screen().matches("id:guide-game-notice").unwrap());
            assert!(
                !app.screen()
                    .matches("id:guide-ui >> role:cell[/Tennis Classics/]")
                    .unwrap()
            );
        }
        GuideListings::OtherSport => {
            step(app.wait_for("text:/^No listings for Basketball.*Showing all sports/"));
            let tennis = "id:guide-ui >> role:cell[/Tennis Classics/]";
            step(app.wait_for(tennis));
            assert!(app.screen().accessibility_state(tennis).unwrap().selected);
        }
        GuideListings::Empty => {
            step(app.wait_for("text:/^No sports listings at /"));
            assert!(
                !app.screen()
                    .matches("id:guide-ui >> role:cell[/Generated live/]")
                    .unwrap()
            );
        }
    }
    assert!(
        !app.screen()
            .matches("id:guide-ui >> role:cell[/Basketball rewind/]")
            .unwrap()
    );
    if !basketball {
        return;
    }
    let opens = iptv_app::player_opens(0);
    if matches!(listings, GuideListings::BlockedAfterOpening) {
        // Hold the lane that reads the Sports snapshot, so the options the
        // list opened with are still the ones it is rebuilt from.
        let (held, release) = iptv_app::hold_analysis();
        let mut entered = false;
        step(app.wait_outside("Sports analysis worker held", WAIT, || {
            entered = entered || held.try_recv().is_ok();
            entered
        }));
        crate::guide_gate_refusals::block_local_b(app);
        wait_text(app, "guide-game-title", CURRENT_GAME);
        assert!(app.screen().matches(listing).unwrap(), "still listed");
        assert!(!app.screen().matches("id:guide-game-notice").unwrap());
        step(app.press(listing));
        step(app.wait_for(crate::guide_gate_refusals::REFUSED));
        assert_eq!(iptv_app::player_opens(0), opens, "nothing was opened");
        assert!(!app.screen().matches("id:game-check").unwrap());
        assert!(
            app.screen().matches(listing).unwrap(),
            "listed after the block"
        );
        // The refresh does drop it, so the hold is what kept it listed.
        release.send(()).unwrap();
        step(app.wait_for("id:guide-game-notice"));
        step(app.wait_for_gone(listing, WAIT));
        return;
    }
    let speech = archive.then(|| record_announcements(app));
    if archive {
        step(app.press_key("m"));
        step(app.press("role:menuitem[More options]"));
        step(app.press("role:menuitem[Play from the beginning]"));
    } else {
        step(app.press(listing));
    }
    if retry {
        step(
            app.wait_outside("Sports guide archive published", WAIT, || {
                iptv_app::player_opens(0) > opens
            }),
        );
        step(app.press("id:guide-preview"));
        crate::cov_data_player::send(
            app,
            "error",
            serde_json::json!({"code":"ERROR_CODE_PARSING_MANIFEST_MALFORMED"}),
        );
        step(app.wait_for("id:player-retry"));
        let before = iptv_app::player_opens(0);
        step(app.press("id:player-retry"));
        wait_open(app, before);
        step(app.wait_for_gone("id:player-retry", WAIT));
        step(app.press_key("i"));
        // A guide-only candidate has no verified Sports channel number.
        step(app.wait_for("id:player-card >> text:/Channel/"));
        assert!(!app.screen().matches("id:game-check").unwrap());
        assert!(
            !app.screen()
                .matches("id:player-card >> text:/Local B 2:1/")
                .unwrap(),
            "guide retry exposed the score"
        );
        return;
    }
    wait_open(app, opens);
    step(app.wait_for("id:game-check-yes"));
    step(app.wait_for("id:game-check >> text:Local B · Not verified"));
    if let Some(speech) = speech {
        speech.wait(app, "the archive question was announced", WAIT, |texts| {
            texts
                .iter()
                .any(|text| text.contains("Is this Northport versus Lake City?"))
        });
    }
    step(app.press("id:game-check-yes"));
    step(app.wait_for("id:app-notice >> text:/^Saved on this TV:/"));
    step(app.press_key("i"));
    if !archive {
        wait_text(app, "player-card-game", "Live · Confirmed on this TV");
    }
    step(app.press_key("i"));
    let answered = "id:menu-panel >> role:menuitem[/^Local B.*Confirmed by you$/]";
    step(app.wait_for(answered));
    step(app.long_press(answered));
    step(app.press("role:menuitem[Forget my answer]"));
    step(app.wait_for(look));
}
