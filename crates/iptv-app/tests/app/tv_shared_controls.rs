//! Shared pointer/TV controls and guide preview retain one native player.
use crate::AppHeadlessExt;
use crate::browse_fixture::choose_fullscreen;
use crate::personalization::{self, step};
use crate::recorded::Recorded;
use iptv_settings::{Settings, Value};
use nsh_core::{MountItem, NodeId, platform::Idiom};
use std::{collections::HashMap, sync::Mutex, time::Duration};

/// What [`record_players`] recorded: the `tv.player` mounts, moves and
/// sources.
#[derive(Clone, Debug, Default)]
pub(crate) struct Lifetime {
    pub(crate) players: Vec<NodeId>,
    pub(crate) removed: Vec<NodeId>,
    pub(crate) inserts: HashMap<NodeId, usize>,
    pub(crate) sources: Vec<String>,
}

/// The `tv.player` [`Lifetime`] a test recorded, read by waiting for it.
pub(crate) type Players = Recorded<Lifetime>;

impl Players {
    /// Waits until a `tv.player` mounted; the first one.
    #[track_caller]
    pub(crate) fn first_player(&self, app: &mut crate::Headless) -> NodeId {
        self.wait(app, "a tv.player mounts", Duration::from_secs(10), |l| {
            !l.players.is_empty()
        })
        .players[0]
    }
}

pub(crate) fn selected(app: &crate::Headless, id: &str) -> bool {
    app.screen()
        .accessibility_state(&format!("id:{id}"))
        .is_ok_and(|s| s.selected)
}

/// `player` (a [`Players::first_player`], or the screen's `video-player`)
/// is still the one `tv.player`, never detached or moved, and shows.
#[track_caller]
pub(crate) fn persistent(app: &crate::Headless, lifetime: &Players, player: NodeId) {
    lifetime.never("not the one tv.player", |l| l.players != [player]);
    lifetime.never("the player detached", |l| l.removed.contains(&player));
    lifetime.never("the player reparented", |l| {
        l.inserts.get(&player) != Some(&1)
    });
    assert!(
        app.screen()
            .layout_nodes()
            .iter()
            .any(|n| n.id == player && !n.hidden)
    );
}

/// Records the `tv.player` mounts, moves and sources from now on, for
/// [`persistent`]; in a launch's setup hook, from the app's start.
pub(crate) fn record_players(app: &mut crate::Headless) -> Players {
    let lifetime = Players::default();
    record_players_into(app, lifetime.clone());
    lifetime
}

/// [`record_players`], into `observed`.
pub(crate) fn record_players_into(app: &mut crate::Headless, observed: Players) {
    app.observe(move |_, batch| {
        observed.record(|recorded| {
            for item in &batch.items {
                match item {
                    MountItem::Component { id, name } if name.as_ref() == "tv.player" => {
                        recorded.players.push(*id)
                    }
                    MountItem::ComponentProps { props, .. } => {
                        for (key, value) in props {
                            if key.as_ref() == "source"
                                && let Some(source) =
                                    value.as_ref().map(crate::support::upstream_source)
                                && let Some(url) = source["url"].as_str()
                            {
                                recorded.sources.push(url.into());
                            }
                        }
                    }
                    MountItem::Insert { child, .. } => {
                        *recorded.inserts.entry(*child).or_default() += 1
                    }
                    MountItem::Remove { id } | MountItem::Delete { id } => {
                        recorded.removed.push(*id)
                    }
                    _ => {}
                }
            }
        })
    });
}

fn preview_fixture(home: crate::isolated::Home) -> (personalization::Fixture, Players) {
    preview_fixture_with(home, |_| {})
}

/// [`preview_fixture`] with its settings adjusted by `adjust`.
pub(crate) fn preview_fixture_with(
    home: crate::isolated::Home,
    adjust: impl FnOnce(&mut Settings),
) -> (personalization::Fixture, Players) {
    let lifetime = Players::default();
    let recorder = lifetime.clone();
    let mut settings = Settings::new();
    settings
        .set("guide.stay_on_guide", Value::Bool(true))
        .unwrap();
    settings.set("guide.autoplay", Value::Bool(true)).unwrap();
    settings
        .set("guide.switch_delay", Value::ms(1_500))
        .unwrap();
    settings
        .set("general.resume_last_channel", Value::Bool(false))
        .unwrap();
    adjust(&mut settings);
    let fixture = personalization::start_with_setup(home, settings, move |app| {
        record_players_into(app, recorder);
    });
    (fixture, lifetime)
}

#[test]
fn tv_can_scroll_long_program_details_and_reopen_at_the_top() {
    let Some(home) = isolated!() else { return };
    const PROGRAM: &str = "Generated long program";
    const DETAILS: &str = "id:description-scroll >> text:Generated long program";
    let guide = home.path().join("details.xml");
    let synopsis = "This is a generated program synopsis with several lines. ".repeat(36);
    let xml = crate::support::guide(crate::support::now(), &[("one", "Local A", PROGRAM)])
        .replace("</title>", &format!("</title><desc>{synopsis}</desc>"));
    std::fs::write(&guide, xml).unwrap();
    let mut settings = Settings::new();
    settings
        .set("guide.stay_on_guide", Value::Bool(true))
        .unwrap();
    settings.set("guide.autoplay", Value::Bool(false)).unwrap();
    let mut fixture = personalization::launch_prepared(
        home,
        settings,
        |path, source| {
            crate::isolated::open_database(path)
                .unwrap()
                .set_guide_sources(
                    source,
                    &[iptv_store_sqlite::GuideSource {
                        feed: iptv_epg::FeedId(1001),
                        provider_index: None,
                        url: iptv_providers::SecretUrl::new(guide.to_string_lossy()),
                        name: None,
                        enabled: true,
                        shift_minutes: 0,
                    }],
                )
                .unwrap();
        },
        |config| {
            config.viewport =
                nsh_core::Size::new(nsh_core::prelude::px(960.0), nsh_core::prelude::px(540.0));
        },
        |_| {},
    );
    let app = &mut fixture.app;
    step(app.set_environment("TV remote", |env| env.idiom = Idiom::Tv));
    step(app.wait_for_within("text:Generated long program", Duration::from_secs(20)));
    step(app.open_guide_groups());
    step(app.press_key("right"));
    choose_fullscreen(app);
    step(app.press_key("m"));
    for _ in 0..12 {
        if selected(app, "play-bar-details") {
            break;
        }
        step(app.press_key("right"));
    }
    assert!(selected(app, "play-bar-details"));
    step(app.press_key("enter"));
    step(app.wait_for(DETAILS));
    let title_y = |app: &crate::Headless| {
        let nodes = app.screen().layout_nodes();
        let scroll = nodes
            .iter()
            .find(|node| node.test_id.as_deref() == Some("description-scroll"))
            .unwrap();
        assert!(
            scroll
                .scroll
                .as_ref()
                .unwrap()
                .content_size
                .unwrap()
                .height
                .0
                > scroll.bounds.size.height.0,
            "the synopsis needs to scroll"
        );
        let card = nodes.iter().find(|node| node.parent == scroll.id).unwrap();
        nodes
            .iter()
            .find(|node| {
                node.parent == card.id && node.text.as_ref().is_some_and(|t| t.text.text == PROGRAM)
            })
            .unwrap()
            .bounds
            .origin
            .y
            .0
    };
    let top = title_y(app);
    step(app.press_key("down"));
    assert!(title_y(app) < top - 1.0);
    step(app.press_key("up"));
    assert!((title_y(app) - top).abs() <= 0.5);
    step(app.press_key("down"));
    assert!(title_y(app) < top - 1.0);
    step(app.back());
    assert!(selected(app, "play-bar-details"));
    step(app.press_key("enter"));
    step(app.wait_for(DETAILS));
    assert!((title_y(app) - top).abs() <= 0.5);
}

#[test]
fn tv_guide_preview_and_shared_bar_keep_the_existing_player_and_route_dpad() {
    let Some(home) = isolated!() else { return };
    let (mut fixture, lifetime) = preview_fixture(home);
    let app = &mut fixture.app;
    step(app.set_environment("TV remote", |env| env.idiom = Idiom::Tv));
    step(app.set_viewport(nsh_core::Size::new(
        nsh_core::prelude::px(960.0),
        nsh_core::prelude::px(540.0),
    )));
    let player = app
        .screen()
        .layout_nodes()
        .iter()
        .find(|n| n.test_id.as_deref() == Some("video-player"))
        .unwrap()
        .id;
    // Play B, then focus A: opening the preview must return B, not tune A.
    step(app.press_key("down"));
    step(app.press_key("enter"));
    step(
        app.run_until("B plays in preview", Duration::from_secs(5), |_| {
            iptv_app::player_has_source(0)
        }),
    );
    let opens = iptv_app::player_opens(0);
    step(app.press_key("up"));
    assert!(!selected(app, "guide-preview"));
    step(app.press_key("tab"));
    step(app.press_key("left"));
    step(app.press_key("up"));
    assert!(selected(app, "guide-preview"));
    step(app.press_key("pagedown"));
    step(app.press_key("home"));
    assert!(
        selected(app, "guide-preview"),
        "guide commands do not change the preview's channel anchor"
    );
    // Leaving the guide for the preview cancels A's pending autoplay.
    step(app.run_for(Duration::from_secs(3)));
    assert_eq!(iptv_app::player_opens(0), opens);
    persistent(app, &lifetime, player);
    step(app.press_key("down"));
    assert!(!selected(app, "guide-preview"));
    step(app.press_key("up"));
    step(app.press_key("enter"));
    step(app.wait_for("id:player-banner"));
    assert_eq!(
        iptv_app::player_opens(0),
        opens,
        "preview OK does not tune A"
    );
    persistent(app, &lifetime, player);

    step(app.press_key("m"));
    step(app.wait_for("id:play-bar-layer"));
    assert!(selected(app, "play-bar-play-pause"));
    let bounds = app
        .screen()
        .layout_nodes()
        .into_iter()
        .find(|node| node.test_id.as_deref() == Some("play-bar-play-pause"))
        .expect("the play/pause button")
        .bounds;
    assert!((bounds.origin.x.0 + bounds.size.width.0 / 2.0 - 480.0).abs() <= 0.5);
    // On screen they sit with their clusters at the edges (#478).
    crate::ipad_windows::assert_clusters(app, 960.0, "a TV's live bar");
    // Guide and Favorite are one step either side of live transport.
    step(app.press_key("left"));
    assert!(selected(app, "play-bar-guide"));
    step(app.press_key("right"));
    assert!(selected(app, "play-bar-play-pause"));
    step(app.press_key("right"));
    assert!(selected(app, "play-bar-favorite"));
    // Down over live playback must keep focus in the bar, not zap channels.
    step(app.press_key("down"));
    assert!(selected(app, "play-bar-favorite"));
    assert_eq!(iptv_app::player_opens(0), opens);
    // The program's details follow Favorite; Display is on the sound and
    // picture side, before Channels and Guide.
    step(app.press_key("right"));
    assert!(selected(app, "play-bar-details"));
    for _ in 0..12 {
        if selected(app, "play-bar-picture") {
            break;
        }
        step(app.press_key("left"));
    }
    assert!(selected(app, "play-bar-picture"));
    step(app.press_key("enter"));
    step(app.wait_for("id:chooser-layer >> text:Stretch to fill"));
    step(app.press_key("down"));
    step(app.press_key("enter"));
    step(app.wait_for_gone("text:Stretch to fill", Duration::from_secs(2)));
    assert!(
        selected(app, "play-bar-picture"),
        "popup restores control identity"
    );
    persistent(app, &lifetime, player);
    step(app.back());
    step(app.wait_for_gone("id:play-bar-layer", Duration::from_secs(2)));
    step(app.back());
    assert!(
        selected(app, "guide-preview"),
        "Back restores mini-player focus"
    );
    step(app.press_key("down"));
    assert!(!selected(app, "guide-preview"));
    assert_eq!(iptv_app::player_opens(0), opens);
    persistent(app, &lifetime, player);
    step(app.press_key("up"));
    step(app.press_key("enter"));
    step(app.press_key("m"));
    step(app.wait_for("id:play-bar-layer"));
    step(app.press_key("left"));
    assert!(selected(app, "play-bar-guide"));
    step(app.press_key("enter"));
    step(app.wait_for("id:guide-preview"));
    assert_eq!(iptv_app::player_opens(0), opens);
    persistent(app, &lifetime, player);
    step(app.press_key("f"));
    step(app.press_key("g"));
    assert!(
        !selected(app, "guide-preview"),
        "Overlay returns focus to a visible guide row"
    );
    step(app.press_key("f"));
    step(app.press_remote(nsh_tv::RemoteKey::Stop));
    step(app.wait_outside(
        "stop clears preview playback",
        Duration::from_secs(3),
        || !iptv_app::player_has_source(0),
    ));
    assert!(!selected(app, "guide-preview"));
    step(app.press_key("m"));
    step(app.wait_for("id:menu-panel"));
    assert!(
        !app.screen().matches("id:play-bar-layer").unwrap(),
        "Menu after Stop stays in the guide"
    );
    persistent(app, &lifetime, player);
}

fn width(app: &crate::Headless, id: &str) -> f32 {
    app.screen()
        .layout_nodes()
        .iter()
        .find(|node| node.test_id.as_deref() == Some(id))
        .unwrap_or_else(|| panic!("missing {id}"))
        .bounds
        .size
        .width
        .0
}

#[test]
fn tv_rail_keeps_settings_inside_the_available_height() {
    let Some(home) = isolated!() else { return };
    let (mut fixture, _) = preview_fixture(home);
    let app = &mut fixture.app;
    step(app.set_environment("TV remote with a bottom inset", |env| {
        env.idiom = Idiom::Tv;
        env.safe_area.bottom = nsh_core::prelude::px(24.0);
    }));
    step(app.set_viewport(nsh_core::Size::new(
        nsh_core::prelude::px(640.0),
        nsh_core::prelude::px(360.0),
    )));
    step(app.press_key("left"));
    step(app.press_key("left"));
    step(app.wait_for("id:navigation-rail >> text:Settings"));

    let settings = app
        .screen()
        .layout_nodes()
        .into_iter()
        .find(|node| {
            !node.hidden
                && node
                    .text
                    .as_ref()
                    .is_some_and(|text| text.text.text == "Settings")
        })
        .expect("Settings is laid out in the visible rail");
    assert!(
        settings.bounds.origin.y.0 + settings.bounds.size.height.0 <= 336.0,
        "Settings is fully inside the 24-point bottom-safe TV viewport: {:?}",
        settings.bounds
    );
}

#[test]
fn the_rail_reaches_preview_on_desktop_and_tv_without_reopening_video() {
    let Some(home) = isolated!() else { return };
    let (mut fixture, lifetime) = preview_fixture(home);
    let app = &mut fixture.app;
    let player = app
        .screen()
        .layout_nodes()
        .iter()
        .find(|node| node.test_id.as_deref() == Some("video-player"))
        .unwrap()
        .id;
    step(app.press_key("down"));
    step(app.press_key("enter"));
    step(
        app.run_until("B plays in preview", Duration::from_secs(5), |_| {
            iptv_app::player_has_source(0)
        }),
    );
    let opens = iptv_app::player_opens(0);
    for idiom in [Idiom::Desktop, Idiom::Tv] {
        step(app.set_environment("shared preview navigation", |env| {
            env.idiom = idiom;
            env.os = if idiom == Idiom::Desktop {
                nsh_core::platform::Os::Linux
            } else {
                nsh_core::platform::Os::Android
            };
        }));
        let (w, h) = if idiom == Idiom::Tv {
            (960.0, 540.0)
        } else {
            (1280.0, 720.0)
        };
        step(app.set_viewport(nsh_core::Size::new(
            nsh_core::prelude::px(w),
            nsh_core::prelude::px(h),
        )));
        step(app.open_guide_groups());
        step(app.press("id:guide-groups >> text:Favorites"));
        if idiom == Idiom::Desktop {
            step(app.press_key("tab"));
        }
        // Left enters Search; its expanded sidebar remains in place during preview focus.
        step(app.press_key("left"));
        let rail_width = width(app, "navigation-rail");
        assert!(rail_width > 100.0, "expanded rail");
        step(app.press_key("up"));
        assert!(selected(app, "guide-preview"), "Search, {idiom:?}");
        assert_eq!(width(app, "navigation-rail"), rail_width);
        step(app.run_for(Duration::from_secs(3)));
        assert_eq!(iptv_app::player_opens(0), opens);
        step(app.press_key("down"));
        step(app.press_key("enter"));
        step(app.wait_for("id:search-screen"));
        step(app.back());
        step(app.wait_for_gone("id:search-screen", Duration::from_secs(2)));
        // Back from the preview also returns to Search, whose OK opens search again.
        step(app.press_key("up"));
        assert!(selected(app, "guide-preview"));
        step(app.back());
        step(app.press_key("enter"));
        step(app.wait_for("id:search-screen"));
        step(app.back());
        step(app.wait_for_gone("id:search-screen", Duration::from_secs(2)));
        assert_eq!(iptv_app::player_opens(0), opens);
        persistent(app, &lifetime, player);
    }
}

#[test]
fn numeric_channel_entry_commits_corrected_identity_and_invalid_input_does_not_zap() {
    let Some(home) = isolated!() else { return };
    // No preview autoplay: while the stored library loads, the manual clock
    // can pass the switch delay and autoplay the synthetic guide's first
    // channel, a source this scenario did not choose.
    let (mut fixture, lifetime) = preview_fixture_with(home, |settings| {
        settings.set("guide.autoplay", Value::Bool(false)).unwrap();
    });
    let app = &mut fixture.app;
    step(app.set_environment("TV digits", |env| env.idiom = Idiom::Tv));
    let player = app
        .screen()
        .layout_nodes()
        .into_iter()
        .find(|node| node.test_id.as_deref() == Some("video-player"))
        .unwrap()
        .id;
    step(app.press_key("2"));
    step(app.press_key("9"));
    step(app.press_key("backspace"));
    step(app.press_key("enter"));
    let recorded = lifetime.wait(
        app,
        "corrected numeric choice publishes Local B's identified source",
        Duration::from_secs(10),
        |l| {
            l.sources
                .last()
                .is_some_and(|url| url == "http://example.test/b")
        },
    );
    assert_eq!(recorded.sources, ["http://example.test/b"]);
    // On the guide, Enter submits numeric input. Fullscreen Enter can show
    // controls instead, which would clear the digits without submitting them.
    step(app.press_key("f"));
    let playing_marker = "id:guide-row >> text:▶";
    step(app.wait_for(playing_marker));
    let local_b = app.screen().id(playing_marker).unwrap();
    let opens = iptv_app::player_opens(0);
    let tune_requests = iptv_app::main_tune_requests();
    step(app.press_key("9"));
    step(app.press_key("9"));
    step(app.wait_for("id:app-notice >> text:99"));
    step(app.press_key("enter"));
    assert_eq!(
        iptv_app::main_tune_requests(),
        tune_requests,
        "an unknown number must not request a tune"
    );
    assert_eq!(app.screen().id(playing_marker).unwrap(), local_b);
    assert_eq!(iptv_app::player_opens(0), opens);
    lifetime.never("the unknown number published a source", |l| {
        l.sources != ["http://example.test/b"]
    });

    step(app.press_key("1"));
    step(app.press_key("enter"));
    let recorded = lifetime.wait(
        app,
        "following valid numeric choice publishes Local A's identified source",
        Duration::from_secs(10),
        |l| {
            l.sources
                .last()
                .is_some_and(|url| url == "http://example.test/a")
        },
    );
    assert_eq!(iptv_app::main_tune_requests(), tune_requests + 1);
    assert_eq!(
        recorded.sources,
        ["http://example.test/b", "http://example.test/a"],
        "the valid recovery publishes just one new source"
    );
    assert_eq!(
        iptv_app::player_opens(0),
        opens + 1,
        "the valid recovery opens the player once"
    );
    persistent(app, &lifetime, player);
}

#[test]
fn a_closed_menu_or_back_cancels_the_pending_channel_number() {
    let Some(home) = isolated!() else { return };
    let (mut fixture, lifetime) = preview_fixture_with(home, |settings| {
        settings.set("guide.autoplay", Value::Bool(false)).unwrap();
    });
    let app = &mut fixture.app;
    step(app.set_environment("desktop keyboard and pointer", |env| {
        env.idiom = Idiom::Desktop;
        env.os = nsh_core::platform::Os::Linux;
    }));
    step(app.wait_for("id:guide-ui >> label:Local B"));
    let before = iptv_app::main_tune_requests();

    step(app.press_key("3"));
    step(app.wait_for("id:app-notice >> text:3"));
    // Open and dismiss the menu through pointer input. Either another
    // key or platform Back could independently cancel digits.
    step(app.right_click("id:guide-ui >> label:Local B"));
    let menu = "id:menu-panel >> text:/^(Add to favorites|Remove from favorites)$/";
    step(app.wait_for(menu));
    let layer = app.screen().id("id:menu-layer").unwrap();
    let backdrop = app
        .screen()
        .layout_nodes()
        .into_iter()
        .find(|node| {
            node.parent == layer
                && node.test_id.is_none()
                && node.bounds.origin.x.0 == 0.0
                && node.bounds.size.width.0 > 0.0
        })
        .expect("the pressable backdrop beside the menu panel");
    step(app.press(&format!("view:{}", backdrop.id)));
    step(app.wait_for_gone(menu, Duration::from_secs(2)));
    step(app.run_for(Duration::from_millis(1_500)));
    assert_eq!(
        iptv_app::main_tune_requests(),
        before,
        "closing the menu must not revive the number"
    );

    step(app.press_key("1"));
    step(app.wait_for("id:app-notice >> text:1"));
    step(app.back());
    step(app.run_for(Duration::from_millis(1_500)));
    assert_eq!(
        iptv_app::main_tune_requests(),
        before,
        "Back must cancel the number"
    );

    step(app.press_key("2"));
    step(app.wait_for("id:app-notice >> text:2"));
    step(app.run_for(Duration::from_millis(1_500)));
    let played = lifetime.wait(
        app,
        "an uninterrupted digit tunes the identified Local B source",
        Duration::from_secs(10),
        |l| {
            l.sources
                .last()
                .is_some_and(|url| url == "http://example.test/b")
        },
    );
    assert_eq!(played.sources, ["http://example.test/b"]);
    assert_eq!(iptv_app::main_tune_requests(), before + 1);
}

#[test]
fn live_play_bar_expires_and_back_dismisses_without_stopping() {
    let Some(home) = isolated!() else { return };
    let _ = env_logger::Builder::new()
        .filter_module(
            "iptv_runtime::recordings::shared::source_preparation",
            log::LevelFilter::Debug,
        )
        .filter_module("iptv_app::source_publication", log::LevelFilter::Debug)
        .format_timestamp_millis()
        .is_test(true)
        .try_init();
    let mut settings = Settings::new();
    settings
        .set("guide.stay_on_guide", Value::Bool(false))
        .unwrap();
    settings.set("guide.switch_delay", Value::ms(500)).unwrap();
    // The local 404 drives the shared-input probe to its fallback without DNS.
    let server = crate::support::Server::start(&[]);
    let playlist = personalization::M3U.replace("http://example.test/", &server.url("/"));
    let mut fixture = personalization::start_with_playlist(home, settings, &playlist);
    let app = &mut fixture.app;
    step(app.set_environment("TV remote", |env| env.idiom = Idiom::Tv));
    choose_fullscreen(app);
    step(app.wait_for("id:player-banner"));
    step(app.run_for(Duration::from_millis(3_100)));
    assert!(!app.screen().matches("id:player-banner").unwrap());
    let playing = iptv_app::player_opens(0);
    assert!(iptv_app::player_has_source(0));

    step(app.press_key("enter"));
    step(app.wait_for("id:play-bar-layer"));
    step(app.run_for(Duration::from_millis(2_500)));
    assert!(app.screen().matches("id:play-bar-layer").unwrap());
    step(app.run_for(Duration::from_millis(600)));
    assert!(!app.screen().matches("id:play-bar-layer").unwrap());
    assert_eq!(iptv_app::player_opens(0), playing);
    assert!(iptv_app::player_has_source(0));

    step(app.press_key("enter"));
    step(app.wait_for("id:play-bar-layer"));
    step(app.back());
    assert!(!app.screen().matches("id:play-bar-layer").unwrap());
    assert!(iptv_app::player_has_source(0));

    step(app.press_key("down"));
    step(app.run_for(Duration::from_millis(500)));
    step(app.wait_for("id:player-banner"));
    step(
        app.run_until("the next channel starts", Duration::from_secs(5), |_| {
            iptv_app::player_opens(0) == playing + 1
        }),
    );
    step(app.run_for(Duration::from_millis(3_100)));
    assert!(!app.screen().matches("id:player-banner").unwrap());
    assert!(iptv_app::player_has_source(0));
}

#[test]
fn tv_shows_a_visible_back_once_touch_is_used_and_hides_it_for_keys() {
    let Some(home) = isolated!() else { return };
    let mut fixture = personalization::start(home, Settings::new());
    let app = &mut fixture.app;
    step(app.set_environment("TV remote", |env| env.idiom = Idiom::Tv));
    choose_fullscreen(app);
    step(app.wait_for("id:player-banner"));
    step(app.press_key("m"));
    step(app.wait_for("id:play-bar-layer"));
    assert!(
        !app.screen().matches("id:play-bar-back").unwrap(),
        "the remote has its own Back"
    );
    // A touch on a control: the input, not the device, decides.
    step(app.press("id:play-bar-mute"));
    step(app.wait_for("id:play-bar-back"));
    // A key returns to the remote's view.
    step(app.press_key("right"));
    step(app.wait_for_gone("id:play-bar-back", Duration::from_secs(2)));
    // So does the remote's Back, which the platform handles.
    step(app.press("id:play-bar-mute"));
    step(app.wait_for("id:play-bar-back"));
    step(app.press_remote(nsh_tv::RemoteKey::Back));
    step(app.wait_for_gone("id:play-bar-back", Duration::from_secs(2)));
}

/// The menu's heading names the channel; Back closes it.
#[track_caller]
fn menu_opens_for(app: &mut crate::Headless, channel: &str) {
    let favorite = "id:menu-panel >> text:/^(Add to favorites|Remove from favorites)$/";
    step(app.wait_for(favorite));
    assert!(
        app.screen()
            .matches(&format!("id:menu-panel >> text:/^{channel}$/"))
            .unwrap(),
        "the menu is for {channel}: {:?}",
        app.screen().texts()
    );
    assert!(
        !app.screen()
            .matches("id:menu-panel >> text:Search")
            .unwrap()
    );
    assert!(
        !app.screen()
            .matches("id:menu-panel >> text:Manage favorites…")
            .unwrap()
    );
    step(app.back());
    step(app.wait_for_gone(favorite, Duration::from_secs(2)));
}

#[test]
fn touch_and_pointer_reach_the_menu_without_a_shortcut() {
    let Some(home) = isolated!() else { return };
    let mut fixture = personalization::start(home, Settings::new());
    let app = &mut fixture.app;
    // A desktop: a mouse to right-click with, a touch screen to long-press.
    step(app.set_environment("desktop", |env| {
        env.os = nsh_core::platform::Os::Linux;
        env.idiom = Idiom::Desktop;
    }));
    let opens = iptv_app::player_opens(0);
    // Long press and right-click target the channel header or program.
    // Neither gesture starts playback.
    step(app.long_press("id:guide-ui >> label:Local B"));
    menu_opens_for(app, "Local B");
    step(app.right_click("id:guide-ui >> label:Local B"));
    menu_opens_for(app, "Local B");
    // The first row's second slot: the hour airing now (the first is the
    // ended hour before it, which this row cannot replay or focus).
    let cell = "id:guide-ui >> role:cell[No information] >> nth=1";
    step(app.right_click(cell));
    menu_opens_for(app, "Local A");
    step(app.long_press(cell));
    menu_opens_for(app, "Local A");
    // The program title keeps the full program menu reachable after
    // removal of the header's overflow circle, without a shortcut.
    let program_menu = "id:menu-panel >> text:Manage favorites…";
    step(app.long_press("id:guide-header-program"));
    step(app.wait_for(program_menu));
    step(app.back());
    step(app.wait_for_gone(program_menu, Duration::from_secs(2)));
    step(app.right_click("id:guide-header-program"));
    step(app.wait_for(program_menu));
    step(app.back());
    step(app.wait_for_gone(program_menu, Duration::from_secs(2)));
    assert_eq!(iptv_app::player_opens(0), opens, "a menu never plays");

    step(app.press_key("down"));

    // The player's channel list: a ⋯ per row for channel actions.
    choose_fullscreen(app);
    step(app.wait_for("id:player-banner"));
    step(app.press_key("m"));
    step(app.wait_for("text:Channels"));
    step(app.press("text:Channels"));
    step(app.wait_for("id:channel-list-more"));
    // Down then Enter played the second row; the first row's ⋯ is pressed.
    step(app.wait_for("text:2  Local B  ▶"));
    // The row's ▶ can show before the player is told to open Local B (a
    // slow runner): count from that open, not before it.
    step(
        app.wait_outside("Local B's stream opens", Duration::from_secs(5), || {
            iptv_app::player_opens(0) > opens
        }),
    );
    let playing = iptv_app::player_opens(0);
    step(app.press("label:More options for Local A"));
    menu_opens_for(app, "Local A");
    step(app.run_for(Duration::from_secs(2)));
    assert_eq!(iptv_app::player_opens(0), playing, "a menu never zaps");
    assert!(app.screen().matches("text:2  Local B  ▶").unwrap());
}

static STARTUP_READ: Mutex<Option<iptv_runtime::TestGate>> = Mutex::new(None);

/// The app, with its store writer held before the startup library read is
/// queued on it: a slow startup read.
struct HeldStartupRead;
impl nsh_core::element::Component for HeldStartupRead {
    type Props = <iptv_app::App as nsh_core::element::Component>::Props;
    type Event = <iptv_app::App as nsh_core::element::Component>::Event;

    fn view(
        props: Self::Props,
        cx: nsh_core::element::Scope<Self::Event>,
    ) -> impl nsh_core::prelude::IntoElement {
        let app = iptv_app::App::view(props, cx);
        *STARTUP_READ.lock().unwrap() = Some(iptv_app::hold_writer());
        app
    }
}

/// #453: until the startup library read returns, the guide shows a
/// built-in placeholder. Preview autoplay must not tune it, however long
/// the read takes, and "Play the last channel on start" still plays the
/// stored playlist's last channel once the read returns.
#[test]
fn preview_autoplay_waits_for_the_stored_library_and_the_last_channel_resumes() {
    let Some(home) = isolated!() else { return };
    let lifetime = Players::default();
    let recorder = lifetime.clone();
    let observed = lifetime.clone();
    let mut settings = Settings::new();
    settings
        .set("guide.stay_on_guide", Value::Bool(true))
        .unwrap();
    settings.set("guide.autoplay", Value::Bool(true)).unwrap();
    settings.set("guide.switch_delay", Value::ms(500)).unwrap();
    settings
        .set("general.resume_last_channel", Value::Bool(true))
        .unwrap();
    let mut fixture = personalization::launch_prepared(
        home,
        settings,
        |path, source| {
            let store = crate::isolated::open_database(path).unwrap();
            let b = store
                .load_channels(source, &iptv_store_sqlite::ChannelQuery::default())
                .unwrap()
                .into_iter()
                .find(|row| row.name == "Local B")
                .unwrap();
            std::fs::write(
                path.with_file_name(format!("last_channel-{}", source.0)),
                b.channel.id.as_str(),
            )
            .unwrap();
        },
        |config| config.app = nsh_core::element::Root::of::<HeldStartupRead>().into(),
        move |app| {
            record_players_into(app, recorder);
            step(
                app.wait_outside("the store writer gate", Duration::from_secs(10), || {
                    STARTUP_READ.lock().unwrap().is_some()
                }),
            );
            let read = STARTUP_READ.lock().unwrap().take().unwrap();
            step(crate::isolated::wait_outside(
                app,
                "the store writer held",
                Duration::from_secs(10),
                || read.wait_entered(Duration::ZERO),
            ));
            // The manual clock passes the switch delay several times over
            // while the placeholder guide is on screen.
            step(app.run_for(Duration::from_secs(3)));
            observed.never("preview autoplay tuned the placeholder guide", |l| {
                !l.sources.is_empty()
            });
            read.release();
        },
    );
    let recorded = lifetime.wait(
        &mut fixture.app,
        "the last channel resumes",
        Duration::from_secs(20),
        |l| l.sources.iter().any(|url| url == "http://example.test/b"),
    );
    assert_eq!(
        recorded.sources,
        ["http://example.test/b"],
        "only the last channel plays"
    );
}
