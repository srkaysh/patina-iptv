//! NBA journeys on a dense synthetic lineup with a controlled local day.

use std::time::{Duration, UNIX_EPOCH};

use iptv_library::inspection::SportsPreference;
use iptv_providers::SecretUrl;
use iptv_settings::{Settings, Value, keys};
use iptv_store_sqlite::GuideSource;
use nsh_core::{Size, platform::Idiom, prelude::px};

use crate::{
    Headless,
    browse_fixture::open_rail_item,
    isolated::{Home, open_database},
    personalization::{Fixture, launch_playlist, step},
    sports_playback::{CURRENT_GAME, DELAY, WAIT, streams, wait_open},
    sports_ui::{wait_panel_title, wait_text},
    support::Server,
};

const DAY: i64 = 86_400;
const AGENDA: &str = "id:sports-agenda-events";
const MENU: &str = "id:menu-panel";
const TODAY: &str = "id:sports-groups >> role:tab[Today]";
const BAYVIEW_NEXT: &str = "Lake City – Bayview";
const NORTHPORT_NEXT: &str = "Briar Harbor Glimmers – Northport";

fn home(here: &str, coverage: &str) -> Option<Home> {
    crate::isolated::run_with_env(
        here,
        &[
            ("PATINA_SPORTS_HUB", "1"),
            ("PATINA_TEST_SPORTS_FIXTURES", coverage),
            ("IPTV_TEST_USE_ENGINE_WALL_CLOCK", "1"),
            ("TZ", "UTC0"),
            ("IPTV_TEST_UTC_OFFSET_MINUTES", "0"),
        ],
    )
}

fn launch(home: Home, server: &Server, follow: &[&str]) -> (Fixture, i64) {
    launch_configured(home, server, follow, |_| {})
}

fn launch_configured(
    home: Home,
    server: &Server,
    follow: &[&str],
    configure: impl FnOnce(&mut nsh_engine::EngineConfig),
) -> (Fixture, i64) {
    // The guide's fetch time is stamped from the real clock, and Sports trusts
    // a guide only when it was fetched at or before the app's own time. Pin the
    // app to the next 19:15 UTC, so its clock is never behind the real one.
    let evening = 19 * 3600 + 15 * 60;
    let earliest = crate::support::now() + 300;
    let now = (earliest - evening + DAY - 1).div_euclid(DAY) * DAY + evening;
    let (playlist, xml) = iptv_app::generated_nba_lineup(now, |channel| {
        let path = match channel {
            0 => "/a.m3u8",
            267 => "/b.m3u8",
            _ => "/c.m3u8",
        };
        server.url(&format!("{path}?channel={channel}"))
    });
    let guide = home.path().join("nba.xml");
    std::fs::write(&guide, xml).unwrap();
    let mut settings = Settings::new();
    for (key, value) in [
        (keys::SPORTS_ENABLED.as_str(), Value::Bool(true)),
        (keys::CLOCK.as_str(), Value::choice("h12")),
        (keys::SPORTS_ESPN_FIXTURES.as_str(), Value::Bool(true)),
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
                        feed: iptv_epg::FeedId(408),
                        provider_index: None,
                        url: SecretUrl::new(guide.to_string_lossy()),
                        name: Some("Generated NBA guide".into()),
                        enabled: true,
                        shift_minutes: 0,
                    }],
                )
                .unwrap();
            for slug in follow {
                store
                    .set_sports_follow(&SportsPreference::Team(format!("nba:{slug}")), true)
                    .unwrap();
            }
        },
        |config| {
            config.environment.idiom = Idiom::Tv;
            configure(config);
            config.clock = nsh_core::time::Clock::manual(
                UNIX_EPOCH + Duration::from_secs(u64::try_from(now).unwrap()),
            );
        },
        |_| {},
    );
    step(
        fixture
            .app
            .wait_for_within("text:Generated Evening News", WAIT),
    );
    (fixture, now)
}

fn show_agenda(app: &mut Headless) {
    open_rail_item(app, "Sports hub");
    step(app.wait_for("id:sports-screen"));
    // A tall portrait viewport keeps the whole dense slate addressable.
    step(app.set_viewport(Size::new(px(580.0), px(2200.0))));
    step(app.wait_for_within(AGENDA, WAIT));
}

fn today(app: &mut Headless) {
    // Entry may focus a followed team's next game in Favorites.
    step(app.wait_for(TODAY));
    step(app.press(TODAY));
    assert!(app.screen().selected(TODAY).unwrap());
}

fn close_game_panel(app: &mut Headless) {
    step(app.back());
    step(app.wait_for_gone("id:menu-title", WAIT));
}

fn game(app: &mut Headless, title: &str) {
    let selector = format!("{AGENDA} >> role:button[More options for {title}]");
    step(app.wait_for(&selector));
    step(app.press(&selector));
    wait_panel_title(app, title);
}

#[test]
fn dense_nba_slate_preserves_five_feeds_and_a_twenty_minute_listing_offset() {
    fn here() {}
    let Some(home) = home(std::any::type_name_of_val(&here), "nba-journey") else {
        return;
    };
    let server = streams();
    let (mut fixture, _) = launch(home, &server, &["northport"]);
    let app = &mut fixture.app;
    show_agenda(app);

    let tonight = [
        CURRENT_GAME,
        "East Bay – Red Valley",
        "Summit – Milltown",
        "Silver Junction Metro Thunderbirds – Outer Banks Lighthouses",
        "Copper Glen Kestrels – Spring Bend Archers",
        "Fern Point Foxes – Maple Dunes Rovers",
        "Stone Creek Navigators – Sage Springs Arrows",
        "Pine Bluff Lanterns – Sunset Reef Comets",
        "Winter Falls Owls – Aspen Mesa Pilots",
        "Iron Hollow Falcons – Opal Ridge Drifters",
        "Cedar Ridge Kites – Moss Hills Pioneers",
    ];
    step(
        app.wait_until("all eleven live matchups appear once", WAIT, |screen| {
            tonight.iter().all(|title| {
                screen
                    .count(&format!("{AGENDA} >> role:button[{title}]"))
                    .unwrap()
                    == 1
            })
        }),
    );
    game(app, CURRENT_GAME);
    let verified_feed = |name| format!("{MENU} >> role:menuitem[{name} · Verified]");
    let first_page = [
        "Northport Regional HD",
        "Northport Multifeed 268 HD",
        "Northport Multifeed 269 HD",
    ];
    let next_page = ["Northport Multifeed 270 HD", "Northport Multifeed 271 HD"];
    for feed in first_page {
        step(app.wait_for(&verified_feed(feed)));
    }
    for feed in next_page {
        assert!(!app.screen().matches(&verified_feed(feed)).unwrap());
    }
    let encore = format!("{MENU} >> role:menuitem[/^Northport Encore HD/]");
    assert!(!app.screen().matches(&encore).unwrap());
    step(app.press(&format!("{MENU} >> role:menuitem[Show 2 more channels]")));
    for feed in next_page {
        step(app.wait_for(&verified_feed(feed)));
    }
    for feed in first_page {
        assert!(!app.screen().matches(&verified_feed(feed)).unwrap());
    }
    assert!(!app.screen().matches(&encore).unwrap());
    close_game_panel(app);

    game(app, "East Bay – Red Valley");
    for feed in ["East Bay Metro HD", "Red Valley Regional HD"] {
        step(app.wait_for(&verified_feed(feed)));
    }
}

#[test]
fn a_generic_nba_listing_never_verifies_a_matchup_or_starts_playback() {
    fn here() {}
    let Some(home) = home(std::any::type_name_of_val(&here), "nba-journey") else {
        return;
    };
    let server = streams();
    let (mut fixture, _) = launch(home, &server, &["summit"]);
    let app = &mut fixture.app;
    let opens = iptv_app::player_opens(0);
    let requests = iptv_app::main_tune_requests();
    show_agenda(app);
    game(app, "Summit – Milltown");
    step(app.wait_for(&format!(
        "{MENU} >> text:None of your channels lists this game. Your provider may not carry it."
    )));
    assert!(
        !app.screen()
            .matches(&format!("{MENU} >> role:menuitem[/Verified$/]"))
            .unwrap()
    );
    assert_eq!(iptv_app::main_tune_requests(), requests);
    assert_eq!(iptv_app::player_opens(0), opens);
}

#[test]
fn a_covered_nba_off_night_opens_the_next_games_reminder() {
    fn here() {}
    let Some(home) = home(std::any::type_name_of_val(&here), "nba-journey") else {
        return;
    };
    let server = streams();
    let (mut fixture, now) = launch(home, &server, &["bayview"]);
    let app = &mut fixture.app;
    open_rail_item(app, "Sports hub");
    today(app);
    let kickoff = now + 1_370 * 60;
    let day = iptv_presentation::clock::weekday_at(
        kickoff.div_euclid(DAY),
        iptv_presentation::clock::Style::english_24(),
    );
    let next = format!("Next: {day} 6:05 PM vs Lake City");
    let words = format!("No game tonight · {next}");
    step(app.wait_for_within("id:sports-absence", WAIT));
    step(app.wait_for("id:sports-absence >> text:No game tonight"));
    step(app.wait_for(&format!("id:sports-absence >> text:{next}")));
    step(app.wait_for(&format!(
        "id:sports-timeline >> role:button[Bayview · {words}]"
    )));
    assert!(
        !app.screen()
            .matches("text:Briar Harbor Sunweavers")
            .unwrap()
    );

    step(app.set_viewport(Size::new(px(580.0), px(2200.0))));
    let absence = format!("{AGENDA} >> role:button[Bayview]");
    step(app.wait_for(&absence));
    step(app.wait_for("id:sports-agenda-absence >> text:No game tonight"));
    step(app.wait_for(&format!("id:sports-agenda-absence >> text:{next}")));
    step(app.press(&absence));
    wait_text(app, "menu-title", "Bayview");
    step(app.wait_for(&format!(
        "{MENU} >> role:menuitem[Remind me 10 minutes before tip-off]"
    )));
    // OK uses the row focused on entry. The persisted game proves which action ran.
    step(app.press_key("enter"));
    step(app.wait_for(&format!("{MENU} >> role:menuitem[Cancel reminder]")));
    step(
        app.wait_outside("tomorrow's Bayview reminder is saved", WAIT, || {
            let saved = open_database(&fixture.path)
                .unwrap()
                .sports_reminders()
                .unwrap();
            matches!(saved.as_slice(), [reminder]
            if reminder.lead_seconds == 600 && reminder.event.0 == "generated/nba/bayview-tomorrow")
        }),
    );

    close_game_panel(app);
    step(app.press("id:sports-agenda-groups >> role:tab[Favorites]"));
    step(app.wait_for(&format!("{AGENDA} >> role:button[{BAYVIEW_NEXT}]")));
}

#[test]
fn partial_nba_coverage_leaves_a_followed_team_off_the_today_agenda() {
    fn here() {}
    let Some(home) = home(std::any::type_name_of_val(&here), "nba-journey-partial") else {
        return;
    };
    let server = streams();
    let (mut fixture, _) = launch(home, &server, &["bayview"]);
    let app = &mut fixture.app;
    open_rail_item(app, "Sports hub");
    today(app);
    step(app.set_viewport(Size::new(px(580.0), px(2200.0))));
    // This provider-only matchup shows the partial fixture batch has been published.
    step(app.wait_for_within(&format!("{AGENDA} >> role:button[Summit – Milltown]"), WAIT));
    assert!(!app.screen().matches("id:sports-agenda-absence").unwrap());
}

#[test]
fn revealing_one_nba_final_leaves_the_other_final_hidden() {
    fn here() {}
    let Some(home) = home(std::any::type_name_of_val(&here), "nba-journey") else {
        return;
    };
    let server = streams();
    let (mut fixture, _) = launch(home, &server, &[]);
    let app = &mut fixture.app;
    show_agenda(app);

    game(app, "Harvest Bay Meteors – Marble Vale Herons");
    let show = format!("{MENU} >> role:menuitem[/^Show the score/]");
    step(app.wait_for(&show));
    wait_text(app, "menu-game-state", "Final");
    assert!(!app.screen().matches("id:menu-game-score").unwrap());
    step(app.press(&show));
    wait_text(app, "menu-game-score", "108–99");
    close_game_panel(app);
    assert!(app.screen().matches("role:button[Show scores]").unwrap());

    game(app, "Juniper Ridge Egrets – Lilac Shore Ravens");
    step(app.wait_for(&show));
    wait_text(app, "menu-game-state", "Final");
    assert!(!app.screen().matches("id:menu-game-score").unwrap());
}

#[test]
fn a_followed_live_game_opens_full_screen_before_tomorrows_game() {
    fn here() {}
    let Some(home) = home(std::any::type_name_of_val(&here), "nba-journey") else {
        return;
    };
    let server = streams();
    let (mut fixture, _) = launch(home, &server, &["northport"]);
    let app = &mut fixture.app;
    open_rail_item(app, "Sports hub");
    wait_text(app, "sports-focused-event", CURRENT_GAME);
    step(app.wait_for("id:sports-screen >> text:/^Northport .* · On your channels$/"));
    // Channel availability can precede the live-or-replay action.
    wait_text(app, "sports-ok-hint", "OK: watch live or from tip-off");
    let opens = iptv_app::player_opens(0);
    let surface = crate::vod_library::player(app);
    step(app.press_key("enter"));
    let live = "id:sports-start-over >> role:button[Watch live]";
    step(app.wait_for(live));
    assert_eq!(iptv_app::player_opens(0), opens);
    step(app.press(live));
    step(app.run_for(DELAY));
    wait_open(app, opens);
    step(app.wait_for_gone("id:sports-screen", WAIT));
    wait_text(app, "player-banner-game", CURRENT_GAME);
    assert_eq!(iptv_app::player_opens(0), opens + 1);
    assert_eq!(crate::vod_library::player(app), surface);

    step(app.back());
    step(app.back());
    wait_text(app, "sports-focused-event", CURRENT_GAME);
    step(app.wait_for("id:sports-preview >> text:Preview · OK for full screen"));
    step(app.set_viewport(Size::new(px(580.0), px(2200.0))));
    step(app.press("id:sports-agenda-groups >> role:tab[Favorites]"));
    step(app.wait_for(&format!("{AGENDA} >> role:button[{CURRENT_GAME}]")));
    game(app, NORTHPORT_NEXT);
    step(
        app.wait_until("tomorrow's tip-off appears in the panel", WAIT, |screen| {
            screen.layout_nodes().into_iter().any(|node| {
                !node.hidden
                    && node.test_id.as_deref() == Some("menu-game-state")
                    && node
                        .text
                        .is_some_and(|text| text.text.text.ends_with("6:05 PM"))
            })
        }),
    );
}

#[test]
fn native_idle_reminders_keep_permission_recovery() {
    use nsh_core::{
        Command, EventKind, EventPayload, MountItem, PayloadValue, ROOT_ID,
        notifications::{NotificationCommand, NotificationEvent},
        platform::Os,
    };

    fn here() {}
    let Some(home) = home(std::any::type_name_of_val(&here), "nba-journey") else {
        return;
    };
    let server = streams();
    let (mut fixture, _) = launch_configured(home, &server, &["bayview"], |config| {
        config.environment.notifications = true;
        config.environment.os = Os::Android;
    });
    let app = &mut fixture.app;
    let commands = crate::recorded::Recorded::<Vec<(u32, bool)>>::default();
    let recorded = commands.clone();
    app.observe(move |_, batch| {
        for item in &batch.items {
            if let MountItem::Command {
                command: Command::Notification(NotificationCommand::Permission { id, ask }),
                ..
            } = item
            {
                recorded.record(|commands| commands.push((*id, *ask)));
            }
        }
    });
    open_rail_item(app, "Sports hub");
    today(app);
    step(app.set_viewport(Size::new(px(580.0), px(2200.0))));
    step(app.wait_for("id:sports-agenda-absence >> text:No game tonight"));
    step(app.press(&format!("{AGENDA} >> role:button[Bayview]")));
    step(app.press("id:menu-panel >> role:menuitem[Remind me 10 minutes before tip-off]"));
    let permission = commands.wait(app, "a reminder permission check", WAIT, |items| {
        items.iter().any(|(_, ask)| !ask)
    });
    let publish_permission = |app: &Headless, id: u32, status: &str| {
        app.engine().control().dispatch_event(
            ROOT_ID,
            EventKind::Notification,
            EventPayload::Map(vec![
                (NotificationEvent::ID, PayloadValue::Number(f64::from(id))),
                (
                    NotificationEvent::PERMISSION,
                    PayloadValue::Str(status.to_owned()),
                ),
            ]),
        );
    };
    let mut last = 0;
    for (id, _) in permission {
        publish_permission(app, id, "default");
        last = last.max(id);
    }
    let enable = "id:menu-panel >> role:menuitem[/^Enable notifications/]";
    step(app.wait_for("id:menu-panel >> text:Android notifications are off"));
    step(app.press(enable));
    let checked = commands.wait(
        app,
        "idle panel checks notification permission",
        WAIT,
        |items| items.iter().any(|(id, ask)| *id > last && !ask),
    );
    let (id, _) = checked
        .into_iter()
        .rfind(|(id, ask)| *id > last && !ask)
        .unwrap();
    publish_permission(app, id, "default");
    let permission = commands.wait(
        app,
        "idle panel requests notification permission",
        WAIT,
        |items| items.iter().any(|(_, ask)| *ask),
    );
    let (id, _) = permission.into_iter().find(|(_, ask)| *ask).unwrap();
    publish_permission(app, id, "denied");
    let refreshed = commands.wait(
        app,
        "the idle panel rechecks after the permission prompt",
        WAIT,
        |items| items.iter().any(|(next, ask)| *next > id && !ask),
    );
    let (id, _) = refreshed
        .into_iter()
        .find(|(next, ask)| *next > id && !ask)
        .unwrap();
    publish_permission(app, id, "denied");
    step(app.wait_for(enable));
    step(app.wait_for("id:menu-panel >> role:menuitem[Cancel reminder]"));
}
