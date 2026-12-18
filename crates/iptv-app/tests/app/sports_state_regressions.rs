//! Sports game-state journeys on generated channels and the controlled player.

use std::{sync::atomic::Ordering, time::Duration};

use nsh_tv::RemoteKey;
use serde_json::json;

use super::*;
use crate::{
    AppHeadlessExt, cov_data_player::send, headless::KeyPhase, sports_playback::assert_live_plays,
};

fn open_recent_strip(app: &mut Headless) {
    iptv_app::use_remote_key_phases();
    step(app.remote_phase(RemoteKey::Ok, KeyPhase::Down));
    step(app.run_for(Duration::from_millis(700)));
    step(app.remote_phase(RemoteKey::Ok, KeyPhase::Repeat));
    step(app.remote_phase(RemoteKey::Ok, KeyPhase::Up));
    step(app.wait_for("id:recent-strip-guide"));
}

const SCORED_HISTORY_FEED: &str = "Meridian Sport · Thornwick United 2-1 Calderby Rovers";

fn relaunch_with_watched_channels(home: crate::isolated::Home, idiom: nsh_core::platform::Idiom) {
    use iptv_providers::model::ContentKind;
    use nsh_core::element::Root;

    let server = streams();
    let playlist = home.path().join("synthetic.m3u");
    let mut sports_channel = None;
    // Local C is watched from the guide, independently of Sports.
    let now = crate::support::now().div_euclid(60) * 60;
    let mut guide = iptv_app::generated_sports_guide(now);
    let start = iptv_epg::format_xmltv_time(now - 1_800);
    let stop = iptv_epg::format_xmltv_time(now + 3_600);
    guide.insert_str(
        guide.len() - "</tv>".len(),
        &format!(
            "<programme channel=\"c\" start=\"{start}\" stop=\"{stop}\">\
             <title>Northport 2-1 Lake City (FT)</title></programme>"
        ),
    );
    let Fixture {
        mut app,
        path,
        source,
        home: _home,
    } = launch_prepared(
        home,
        &server,
        false,
        guide,
        |path, source| {
            let parsed =
                iptv_providers::m3u::parse_m3u(&std::fs::read_to_string(playlist).unwrap());
            let channel = &parsed.channels.items[1].id;
            crate::isolated::open_database(path)
                .unwrap()
                .rename_channel(source, channel, Some(SCORED_HISTORY_FEED))
                .unwrap();
            sports_channel = Some(channel.clone());
        },
        |config| config.environment.idiom = idiom,
    );
    let opens = iptv_app::player_opens(0);
    step(app.press("id:guide-row >> label:Local C"));
    step(app.run_for(DELAY));
    wait_open(&mut app, opens);
    watch_from_the_hub(&mut app);
    let sports_channel = sports_channel.expect("the renamed sports channel");
    step(
        app.wait_outside("both plays were committed to SQLite", WAIT, || {
            crate::isolated::open_database(&path)
                .and_then(|store| store.recent(Some(source), Some(ContentKind::Live), 2))
                .is_ok_and(|rows| rows.len() == 2 && rows[0].item_id == sports_channel)
        }),
    );
    drop(app);

    let mut config = nsh_engine::EngineConfig::new(Root::of::<iptv_app::App>());
    config.environment.idiom = idiom;
    if idiom == nsh_core::platform::Idiom::Desktop {
        config.environment.os = nsh_core::platform::Os::Linux;
    }
    config.viewport =
        nsh_core::Size::new(nsh_core::prelude::px(1920.0), nsh_core::prelude::px(1080.0));
    let mut app = Headless::start_controlled(config).unwrap();
    step(app.wait_for("id:guide-row >> text:/Northport 2-1 Lake City/"));
    let mut leaks = Vec::new();
    if idiom == nsh_core::platform::Idiom::Desktop {
        step(app.open_guide_groups());
        step(app.press("id:guide-groups >> role:tab[Recently watched]"));
        check_scored_channel_menu(&mut app, &mut leaks);
        step(app.open_guide_groups());
        step(app.press("id:guide-groups >> role:tab[All channels]"));
        step(app.wait_for(&format!("id:guide-row >> label:{SCORED_HISTORY_FEED}")));
    }
    watch_from_guide(&mut app, "Local A");

    let (surface, scored_row, ordinary_text, ordinary_label) =
        if idiom == nsh_core::platform::Idiom::Tv {
            open_recent_strip(&mut app);
            (
                "id:recent-strip",
                "id:recent-strip-channel >> nth=0",
                "text:Local C",
                "label:/Local C$/",
            )
        } else {
            step(app.press_key("shift+right"));
            step(app.wait_for("id:chooser-items >> text:/Northport vs Lake City/"));
            (
                "id:chooser-items",
                "id:chooser-items >> role:option[/Northport vs Lake City/]",
                "text:/Local C/",
                "role:option[/Local C/]",
            )
        };
    step(app.wait_for(scored_row));
    step(app.wait_for(&format!("{surface} >> {ordinary_text}")));
    step(app.wait_for(&format!("{surface} >> {ordinary_label}")));
    let screen = app.screen();
    let entry = screen.accessibility(Some(scored_row)).unwrap().unwrap();
    let label = entry.label.as_deref().unwrap_or(&entry.name);
    assert!(!label.contains("2-1"), "scored channel name: {label}");
    check_history(&app, surface, &mut leaks);
    assert!(label.contains("Channel"), "show a score-safe channel label");

    if idiom == nsh_core::platform::Idiom::Tv {
        step(app.back());
        step(app.wait_for_gone("id:recent-strip", WAIT));
        step(app.remote_tap(RemoteKey::Left));
        step(app.wait_for("id:channel-list >> role:row >> text:/Local A.*▶/"));
        step(app.remote_tap(RemoteKey::Left));
        step(app.press("id:channel-list-groups >> role:tab[Recently watched]"));
        step(app.wait_for("id:channel-list >> role:row >> text:/Channel [0-9]+/"));
        step(app.wait_for("id:channel-list >> role:row >> text:/Local C/"));
        step(app.wait_for("id:channel-list >> text:/Northport vs Lake City/"));
        check_history(&app, "id:channel-list", &mut leaks);
        step(app.back());
        step(app.remote_tap(RemoteKey::Guide));
        check_scored_channel_menu(&mut app, &mut leaks);
        step(app.wait_for("id:guide-row >> label:Local C"));
        step(app.wait_for("id:guide-row >> text:/Northport vs Lake City/"));
        check_history(&app, "id:guide-ui", &mut leaks);
        step(app.long_press("id:guide-row >> label:Local C"));
        step(app.wait_for("id:menu-panel >> role:header[Local C]"));
        step(app.press("id:menu-panel >> text:More options"));
        step(app.wait_for("id:menu-panel >> text:Manage favorites…"));
        check_history(&app, "id:menu-panel", &mut leaks);
        step(app.press("id:menu-panel >> text:Details"));
        step(app.wait_for("id:description-layer >> text:/^Local C · /"));
        check_history(&app, "id:description-layer", &mut leaks);
        step(app.back());
        step(app.wait_for_gone("id:description-layer >> text:/^Local C · /", WAIT));
        step(app.long_press("id:guide-row >> label:Local C"));
        step(app.press("id:menu-panel >> text:More options"));
        step(app.press("id:menu-panel >> text:Manage favorites…"));
        step(app.wait_for("id:favorites-editor >> text:/Favorites · Recently watched/"));
        step(app.wait_for("id:favorites-editor >> text:Local C"));
        check_history(&app, "id:favorites-editor", &mut leaks);
    } else {
        step(app.press_key("escape"));
        step(app.wait_for_gone("id:chooser-items >> role:option[/Local C/]", WAIT));
        crate::desktop_workflows::show_controls(&mut app, "id:play-bar-multiview");
        step(app.press("id:play-bar-multiview"));
        step(app.press("id:multiview-picker >> role:tab[Recently watched]"));
        step(app.wait_for("id:multiview-picker >> text:/Recently watched · /"));
        step(app.wait_for("id:multiview-picker-channels >> text:/Local C/"));
        step(app.wait_for("id:multiview-picker-channels >> text:/Northport vs Lake City/"));
        check_history(&app, "id:multiview-picker-channels", &mut leaks);
    }
    assert!(
        leaks.is_empty(),
        "history revealed a score on {idiom:?}: {leaks:?}"
    );
}

fn check_scored_channel_menu(app: &mut Headless, leaks: &mut Vec<String>) {
    step(app.long_press("id:guide-row >> label:Channel"));
    step(app.wait_for("id:menu-panel >> text:More options"));
    check_history(app, "id:menu-panel", leaks);
    for selector in ["text:Channel", "role:header[Channel]"] {
        if !app
            .screen()
            .matches(&format!("id:menu-panel >> {selector}"))
            .unwrap()
        {
            leaks.push(format!("missing masked heading {selector}"));
        }
    }
    step(app.press("id:menu-panel >> text:More options"));
    step(app.press("id:menu-panel >> text:Details"));
    let title = "id:description-layer >> text:Northport vs Lake City";
    step(app.wait_for(title));
    check_history(app, "id:description-layer", leaks);
    let subtitle = "id:description-layer >> text:/ · /";
    let accessible = app.screen().accessibility(Some(subtitle)).unwrap().unwrap();
    if !accessible.name.starts_with("Channel · ")
        || !app
            .screen()
            .matches("id:description-layer >> text:/^Channel · /")
            .unwrap()
    {
        leaks.push("missing masked Details subtitle".into());
    }
    step(app.back());
    step(app.wait_for_gone(title, WAIT));

    step(app.long_press("id:guide-row >> label:Channel"));
    step(app.press("id:menu-panel >> role:menuitem[Rename channel name]"));
    let done = "id:organization-name-sheet >> text:Done";
    step(app.wait_for(done));
    check_history(app, "id:organization-name-sheet", leaks);
    step(app.press(done));
    step(app.wait_for_gone(done, WAIT));
}

fn check_history(app: &Headless, surface: &str, leaks: &mut Vec<String>) {
    if accessibility_contains(app, "2-1") {
        leaks.push(format!("{surface} accessibility"));
    }
    for selector in ["text:/2-1/", "label:/2-1/"] {
        let query = format!("{surface} >> {selector}");
        if app.screen().matches(&query).unwrap() {
            leaks.push(query);
        }
    }
}

#[test]
fn tv_recent_history_masks_channel_scores_after_relaunch() {
    let Some(home) = sports_home!() else { return };
    relaunch_with_watched_channels(home, nsh_core::platform::Idiom::Tv);
}

#[test]
fn desktop_recent_history_masks_channel_scores_after_relaunch() {
    let Some(home) = sports_home!() else { return };
    relaunch_with_watched_channels(home, nsh_core::platform::Idiom::Desktop);
}

type WindowTitles = crate::recorded::Recorded<std::collections::HashMap<String, Vec<String>>>;
type Tokens = crate::recorded::Recorded<Vec<u64>>;

/// A headless engine has one observer. Record both the secondary title and
/// the main replay's exact publication in that observer.
fn record_window_titles(app: &mut Headless) -> (WindowTitles, Tokens) {
    use nsh_core::{Command, MountItem, NodeId, desktop::DesktopCommand};
    use std::collections::HashMap;

    let main = crate::vod_library::player(app);
    let tokens = Tokens::default();
    let observed = tokens.clone();
    let titles = WindowTitles::default();
    let seen = titles.clone();
    let windows = crate::recorded::Recorded::<HashMap<NodeId, String>>::default();
    app.observe(move |_, batch| {
        for item in &batch.items {
            if let MountItem::ComponentProps { id, props } = item
                && *id == main
            {
                for (name, source) in props {
                    if name.as_ref() == "source"
                        && let Some(token) =
                            source.as_ref().and_then(|source| source["token"].as_u64())
                    {
                        observed.record(|tokens| tokens.push(token));
                    }
                }
            }
            if let MountItem::Command {
                id,
                command: Command::Desktop(command),
            } = item
            {
                let mut resolved = None;
                let title = match &**command {
                    DesktopCommand::OpenWindow(open) => {
                        let name = open.options.id.clone();
                        windows.record(|map| {
                            map.insert(*id, name.clone());
                        });
                        resolved = Some(name);
                        open.options.attributes.title.clone()
                    }
                    DesktopCommand::SetAttributes(attributes) => {
                        windows.record(|map| {
                            resolved = map.get(id).cloned();
                        });
                        attributes.title.clone()
                    }
                    _ => None,
                };
                if let (Some(title), Some(window)) = (title, resolved) {
                    seen.record(|map| {
                        map.entry(window).or_default().push(title);
                    });
                }
            }
        }
    });
    (titles, tokens)
}

fn relaunch_with_watched_channels_then_show_scores(
    home: crate::isolated::Home,
    idiom: nsh_core::platform::Idiom,
) {
    use iptv_providers::model::ContentKind;
    use nsh_core::element::Root;

    let completed_imports = crate::sports_playback::observe_refreshes();
    let server = streams();
    let playlist = home.path().join("synthetic.m3u");
    let mut sports_channel = None;
    let now = crate::support::now().div_euclid(60) * 60;
    let mut guide = iptv_app::generated_sports_guide(now);
    let start = iptv_epg::format_xmltv_time(now - 1_800);
    let stop = iptv_epg::format_xmltv_time(now + 3_600);
    guide.insert_str(
        guide.len() - "</tv>".len(),
        &format!(
            "<programme channel=\"c\" start=\"{start}\" stop=\"{stop}\">\
             <title>Northport 2-1 Lake City (FT)</title></programme>"
        ),
    );
    let Fixture {
        mut app,
        path,
        source,
        home: _home,
    } = launch_prepared(
        home,
        &server,
        false,
        guide,
        |path, source| {
            let parsed =
                iptv_providers::m3u::parse_m3u(&std::fs::read_to_string(&playlist).unwrap());
            let channel = &parsed.channels.items[1].id;
            crate::isolated::open_database(path)
                .unwrap()
                .rename_channel(source, channel, Some(SCORED_HISTORY_FEED))
                .unwrap();
            sports_channel = Some(channel.clone());
        },
        |config| config.environment.idiom = idiom,
    );
    let opens = iptv_app::player_opens(0);
    step(app.press("id:guide-row >> label:Local C"));
    step(app.run_for(DELAY));
    wait_open(&mut app, opens);
    let before = iptv_app::player_opens(0);
    open_rail_item(&mut app, "Sports hub");
    wait_text(&mut app, "sports-focused-event", CURRENT_GAME);
    step(app.press("role:button[Show scores]"));
    step(app.wait_for("role:button[Hide scores]"));
    select(&mut app);
    wait_open(&mut app, before);
    step(app.press("id:sports-preview"));
    step(app.wait_for_gone("id:sports-screen", WAIT));
    let sports_channel = sports_channel.expect("the renamed sports channel");
    step(
        app.wait_outside("both plays were committed to SQLite", WAIT, || {
            crate::isolated::open_database(&path)
                .and_then(|store| store.recent(Some(source), Some(ContentKind::Live), 2))
                .is_ok_and(|rows| rows.len() == 2 && rows[0].item_id == sports_channel)
        }),
    );
    drop(app);

    let completed = completed_imports();
    let mut config = nsh_engine::EngineConfig::new(Root::of::<iptv_app::App>());
    config.environment.idiom = idiom;
    if idiom == nsh_core::platform::Idiom::Desktop {
        config.environment.os = nsh_core::platform::Os::Linux;
    }
    config.viewport =
        nsh_core::Size::new(nsh_core::prelude::px(1920.0), nsh_core::prelude::px(1080.0));
    let mut app = Headless::start_controlled(config).unwrap();

    // Cached rows can precede a second publication that retires Details.
    step(
        app.wait_outside("the relaunched source finished publishing", WAIT, || {
            completed_imports() > completed
        }),
    );
    step(app.wait_for("id:guide-row >> label:Local A"));
    step(app.wait_for("id:guide-row >> text:/Northport 2-1 Lake City/"));

    let (window_titles, _) = record_window_titles(&mut app);
    // Fresh launch defaults to Hidden: open Sports hub and toggle Show scores for this session.
    open_rail_item(&mut app, "Sports hub");
    wait_text(&mut app, "sports-focused-event", CURRENT_GAME);
    step(app.wait_for("role:button[Show scores]"));
    step(app.press("role:button[Show scores]"));
    step(app.wait_for("role:button[Hide scores]"));
    step(app.back());
    step(app.wait_for_gone("id:sports-screen", WAIT));
    step(app.wait_for("id:guide-ui"));

    // Guide Recently watched shows both the scored channel name and scored programme title.
    step(app.wait_for("id:guide-row >> label:Local A"));
    step(app.open_guide_groups());
    step(app.press("id:guide-groups >> role:tab[Recently watched]"));
    step(app.wait_for_gone("id:guide-row >> label:Local A", WAIT));
    step(app.wait_for(&format!("id:guide-row >> label:{SCORED_HISTORY_FEED}")));
    step(app.wait_for("id:guide-row >> text:/Northport 2-1 Lake City/"));
    step(app.long_press(&format!("id:guide-row >> label:{SCORED_HISTORY_FEED}")));
    step(app.wait_for(&format!(
        "id:menu-panel >> role:header[{SCORED_HISTORY_FEED}]"
    )));
    step(app.press("id:menu-panel >> text:More options"));
    step(app.press("id:menu-panel >> text:Details"));
    step(app.wait_for(&format!(
        "id:description-layer >> text:/^{SCORED_HISTORY_FEED} · /"
    )));
    step(app.back());
    step(app.wait_for_gone("id:description-layer >> text:/ · /", WAIT));

    if idiom == nsh_core::platform::Idiom::Desktop {
        // Secondary player window shows the scored channel title when Show scores is on.
        open_scored_window(&mut app, &window_titles);
        step(app.press_window_close("player-window-1"));
        step(app.wait_outside("player-window-1 closed", WAIT, || {
            !iptv_app::player_has_source(1)
        }));
    }

    step(app.open_guide_groups());
    step(app.press("id:guide-groups >> role:tab[All channels]"));
    step(app.wait_for("id:guide-row >> label:Local A"));
    watch_from_guide(&mut app, "Local A");

    if idiom == nsh_core::platform::Idiom::Tv {
        open_recent_strip(&mut app);
        step(app.wait_for("id:recent-strip-channel >> text:/Thornwick United 2-1/"));
        step(app.back());
        step(app.wait_for_gone("id:recent-strip", WAIT));

        step(app.remote_tap(RemoteKey::Left));
        step(app.wait_for("id:channel-list >> role:row >> text:/Local A.*▶/"));
        step(app.remote_tap(RemoteKey::Left));
        step(app.press("id:channel-list-groups >> role:tab[Recently watched]"));
        // All channels lists the same scored rows, so wait for the tab first.
        step(app.wait_until("Recently watched selected", WAIT, |screen| {
            screen
                .accessibility_state("id:channel-list-groups >> role:tab[Recently watched]")
                .is_ok_and(|state| state.selected)
        }));
        step(app.wait_for("id:channel-list >> role:row >> text:/Thornwick United 2-1/"));
        step(app.wait_for("id:channel-list >> text:/Northport 2-1 Lake City/"));
        step(app.remote_tap(RemoteKey::Left));
        let recent = "id:channel-list-groups >> role:tab[Recently watched]";
        step(app.wait_for(recent));
        assert!(app.screen().accessibility_state(recent).unwrap().selected);
        step(app.back());
        step(app.back());

        step(app.remote_tap(RemoteKey::Guide));
        step(app.long_press("id:guide-row >> label:Local C"));
        step(app.press("id:menu-panel >> text:More options"));
        step(app.press("id:menu-panel >> text:Manage favorites…"));
        step(app.wait_for("id:favorites-editor >> text:/Favorites · Recently watched/"));
        step(app.wait_for("id:favorites-editor >> text:/Thornwick United 2-1/"));
    } else {
        step(app.press_key("shift+right"));
        step(app.wait_for("id:chooser-items >> text:/Thornwick United 2-1/"));
        step(app.wait_for("id:chooser-items >> text:/Northport 2-1 Lake City/"));
        step(app.press_key("escape"));
        step(app.wait_for_gone("id:chooser-items >> text:/Thornwick United 2-1/", WAIT));

        crate::desktop_workflows::show_controls(&mut app, "id:play-bar-multiview");
        step(app.press("id:play-bar-multiview"));
        step(app.press("id:multiview-picker >> role:tab[Recently watched]"));
        step(app.wait_for("id:multiview-picker >> text:/Recently watched · /"));
        step(app.wait_for("id:multiview-picker-channels >> text:/Thornwick United 2-1/"));
        step(app.wait_for("id:multiview-picker-channels >> text:/Northport 2-1 Lake City/"));
    }
}

#[test]
fn tv_recent_history_shows_scores_after_relaunch_when_shown() {
    let Some(home) = sports_home!() else { return };
    relaunch_with_watched_channels_then_show_scores(home, nsh_core::platform::Idiom::Tv);
}

#[test]
fn desktop_recent_history_and_secondary_window_show_scores_after_relaunch() {
    let Some(home) = sports_home!() else { return };
    relaunch_with_watched_channels_then_show_scores(home, nsh_core::platform::Idiom::Desktop);
}

const GUIDE_BANNER_HINT: &str = "id:player-banner-hint";

fn watch_from_guide(app: &mut Headless, channel: &str) {
    let opens = iptv_app::player_opens(0);
    step(app.press(&format!("id:guide-row >> label:{channel}")));
    step(app.run_for(DELAY));
    wait_open(app, opens);
    step(app.press("id:guide-preview"));
    step(app.wait_for(&format!("id:player-banner >> text:/{channel}/")));
    assert!(!app.screen().matches("id:player-banner-game").unwrap());
}

fn wait_guide_banner_hint(app: &mut Headless) {
    wait_text(app, "player-banner-hint", "Hold OK for Live games");
    assert!(!app.screen().matches("id:player-banner-game").unwrap());
}

fn leave_banner_for_guide(app: &mut Headless) {
    step(app.back());
    step(app.wait_for_gone("id:player-banner", WAIT));
    step(app.back());
}

#[test]
fn live_tv_banner_hints_on_the_verified_airing_and_hold_ok_opens_sports() {
    let Some(home) = sports_home!() else { return };
    iptv_app::use_remote_key_phases();
    let server = streams();
    let xml = two_live_games(crate::support::now(), false);
    let listing_start = xml.find("<programme channel=\"a\"").unwrap();
    let end_tag = "</programme>";
    let listing_end = listing_start + xml[listing_start..].find(end_tag).unwrap() + end_tag.len();
    let guide = format!("{}{}", &xml[..listing_start], &xml[listing_end..]);
    let mut fixture = launch_prepared(home, &server, false, guide, |_, _| {}, |_| {});
    let app = &mut fixture.app;

    // Enter directly through Live TV. The Sports hub has never opened.
    watch_from_guide(app, "Local B");
    wait_guide_banner_hint(app);
    open_recent_strip(app);
    step(app.wait_for("id:recent-strip-hub"));
    step(app.wait_for("id:recent-strip >> label:/Northport versus Lake City, Live, Local B/"));
    step(app.back());
    step(app.wait_for_gone("id:recent-strip", WAIT));

    // Local C has a possible airing. Local A has no current listing.
    for (channel, listing) in [
        ("Local C", "Red Valley vs Summit"),
        ("Local A", "No information"),
    ] {
        let opens = iptv_app::player_opens(0);
        step(app.remote_tap(RemoteKey::ChannelUp));
        step(app.run_for(DELAY));
        wait_open(app, opens);
        step(app.wait_for(&format!("id:player-banner >> text:/{channel}/")));
        step(app.wait_for(&format!("id:player-banner >> text:{listing}")));
        step(app.wait_for("id:player-banner >> id:player-time-line"));
        assert!(!app.screen().matches(GUIDE_BANNER_HINT).unwrap());
    }
}

#[test]
fn live_tv_banner_hint_follows_the_sports_setting() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let mut fixture = launch_prepared(
        home,
        &server,
        false,
        two_live_games(crate::support::now(), false),
        |database, _| {
            let file = database.parent().unwrap().join("settings.json");
            let (mut settings, _) =
                iptv_settings::Settings::from_json(&std::fs::read_to_string(&file).unwrap())
                    .unwrap();
            settings
                .set("sports.enabled", iptv_settings::Value::Bool(true))
                .unwrap();
            std::fs::write(file, settings.to_json_string()).unwrap();
        },
        |_| {},
    );
    let app = &mut fixture.app;
    watch_from_guide(app, "Local B");
    wait_guide_banner_hint(app);
    leave_banner_for_guide(app);

    open_rail_item(app, "Settings");
    step(app.press("id:settings-content >> role:tab[Sports]"));
    let control = "id:settings-content >> role:switch[/^Sports Hub/]";
    step(app.press(control));
    step(app.wait_until("Sports is off", WAIT, |screen| {
        screen
            .accessibility_state(control)
            .is_ok_and(|state| state.checked == Some(nsh_core::Checked::False))
    }));
    step(app.press("id:settings-content >> role:button[Close]"));
    step(app.wait_for_gone("id:settings-screen", WAIT));

    // Reenter the channel with a verified snapshot already published earlier.
    step(app.press("id:guide-preview"));
    step(app.wait_for("id:player-banner >> text:Northport vs Lake City"));
    assert!(!app.screen().matches(GUIDE_BANNER_HINT).unwrap());
}

#[test]
fn touch_only_live_tv_banner_has_no_hint_on_a_verified_airing() {
    use nsh_core::{Size, platform::Idiom, prelude::px};

    let Some(home) = sports_home!() else { return };
    let server = streams();
    let mut fixture = launch_prepared(
        home,
        &server,
        false,
        two_live_games(crate::support::now(), false),
        |_, _| {},
        |config| {
            config.environment.idiom = Idiom::Pad;
            config.viewport = Size::new(px(800.0), px(1280.0));
        },
    );
    let app = &mut fixture.app;
    watch_from_guide(app, "Local B");
    step(app.wait_for("id:player-banner >> text:Northport vs Lake City"));
    assert!(!app.screen().matches(GUIDE_BANNER_HINT).unwrap());
    leave_banner_for_guide(app);

    // On the same verified listing, a TV sees the shortcut.
    step(app.set_environment("TV input", |env| env.idiom = Idiom::Tv));
    step(app.press("id:guide-preview"));
    wait_guide_banner_hint(app);
}

fn record_tokens(app: &mut Headless) -> Tokens {
    record_window_titles(app).1
}

fn open_scored_window(app: &mut Headless, window_titles: &WindowTitles) {
    step(app.right_click(&format!("id:guide-row >> label:{SCORED_HISTORY_FEED}")));
    let open = "id:menu-panel >> role:menuitem[Open in new window]";
    step(app.wait_for(open));
    step(app.run_until("Open in new window enabled", WAIT, |screen| {
        screen
            .accessibility_state(open)
            .is_ok_and(|state| !state.disabled)
    }));
    step(app.press(open));
    step(app.wait_outside("secondary source published", WAIT, || {
        iptv_app::player_has_source(1)
    }));
    window_titles.wait(
        app,
        "secondary player window shows scored channel title",
        WAIT,
        |titles| {
            titles
                .get("player-window-1")
                .and_then(|titles| titles.last())
                .is_some_and(|title| title.contains("Thornwick United 2-1"))
        },
    );
}

// Owner ruling (2026-12-16): a replay stays hidden in every window, whatever
// Show scores says there.
#[test]
fn replay_privacy_hides_other_live_windows_too() {
    let Some(home) = sports_home!() else { return };
    check_replay_window(home, true);
}

#[test]
fn replay_privacy_keeps_hidden_live_window_labels_during_seek() {
    let Some(home) = sports_home!() else { return };
    check_replay_window(home, false);
}

fn check_replay_window(home: crate::isolated::Home, shown: bool) {
    let server = streams();
    let guide = iptv_app::generated_sports_guide(crate::support::now());
    let playlist = home.path().join("synthetic.m3u");
    let mut fixture = launch_prepared(
        home,
        &server,
        true,
        guide,
        |path, source| {
            let parsed =
                iptv_providers::m3u::parse_m3u(&std::fs::read_to_string(playlist).unwrap());
            crate::isolated::open_database(path)
                .unwrap()
                .rename_channel(
                    source,
                    &parsed.channels.items[2].id,
                    Some(SCORED_HISTORY_FEED),
                )
                .unwrap();
        },
        |config| {
            config.environment.idiom = nsh_core::platform::Idiom::Desktop;
            config.environment.os = nsh_core::platform::Os::Linux;
        },
    );
    let app = &mut fixture.app;
    let main = crate::vod_library::player(app);
    let (titles, tokens) = record_window_titles(app);
    open_rail_item(app, "Sports hub");
    wait_text(app, "sports-focused-event", CURRENT_GAME);
    step(app.press("role:button[Show scores]"));
    step(app.wait_for("role:button[Hide scores]"));
    step(app.back());
    step(app.wait_for_gone("id:sports-screen", WAIT));
    open_scored_window(app, &titles);
    open_rail_item(app, "Sports hub");
    wait_text(app, "sports-focused-event", CURRENT_GAME);
    if !shown {
        step(app.press("role:button[Hide scores]"));
        step(app.wait_for("role:button[Show scores]"));
    }
    tokens.record(Vec::clear);
    titles.record(|titles| {
        let changes = titles.get_mut("player-window-1").unwrap();
        let current = changes.pop().unwrap();
        changes.clear();
        changes.push(current);
    });
    step(app.press_key("m"));
    wait_panel_title(app, CURRENT_GAME);
    step(app.press("id:menu-panel >> role:menuitem[/^Start from beginning/]"));
    let observed = tokens.wait(
        app,
        "replay published on the main surface",
        WAIT,
        |tokens| !tokens.is_empty(),
    );
    app.engine().control().dispatch_event(
        main,
        nsh_core::EventKind::NativeEvent,
        nsh_core::EventPayload::Native {
            name: "state".into(),
            data: json!({"state":"ready","token":observed.last().unwrap()}),
        },
    );
    app.settle();
    step(app.wait_for_gone("id:sports-screen", WAIT));
    titles.wait(
        app,
        "secondary title protected during replay",
        WAIT,
        |titles| {
            titles["player-window-1"]
                .last()
                .is_some_and(|name| name.starts_with("Channel"))
        },
    );
    titles.record(|titles| titles.get_mut("player-window-1").unwrap().clear());
    let before = iptv_app::player_opens(0);
    step(app.press_key("i"));
    step(app.wait_for("id:player-card"));
    step(app.press_key("right"));
    step(app.wait_for("id:player-time-line >> text:/^⇢/"));
    step(app.press_key("enter"));
    step(app.wait_outside("seek published", WAIT, || {
        iptv_app::player_opens(0) > before
    }));
    // A player open can precede the batch observed alongside window titles.
    let replacement = tokens.wait(app, "seek replacement published", WAIT, |values| {
        values
            .last()
            .is_some_and(|token| Some(token) != observed.last())
    });
    app.engine().control().dispatch_event(
        main,
        nsh_core::EventKind::NativeEvent,
        nsh_core::EventPayload::Native {
            name: "state".into(),
            data: json!({"state":"ready","token":replacement.last().unwrap()}),
        },
    );
    app.settle();
    // The seek preview clears only once the replacement is applied.
    step(app.wait_for_gone("id:player-time-line >> text:/^⇢/", WAIT));
    titles.never("seek exposed a result in the secondary title", |titles| {
        titles["player-window-1"]
            .iter()
            .any(|title| title.contains("Thornwick United 2-1"))
    });
}

enum ReplayRecovery {
    CancelPin,
    SeekBeforeReady,
    RetryBeforeReady,
    Retry,
    Reauthorize,
    Seeking,
}

#[test]
fn replay_privacy_on_cancelled_replacement_before_ready() {
    let Some(home) = sports_home!() else { return };
    check_replay_recovery(home, ReplayRecovery::CancelPin);
}

#[test]
fn replay_privacy_on_seek_before_ready() {
    let Some(home) = sports_home!() else { return };
    check_replay_recovery(home, ReplayRecovery::SeekBeforeReady);
}

#[test]
fn replay_privacy_on_initial_failure() {
    let Some(home) = sports_home!() else { return };
    check_replay_recovery(home, ReplayRecovery::RetryBeforeReady);
}

#[test]
fn replay_privacy_on_retry() {
    let Some(home) = sports_home!() else { return };
    check_replay_recovery(home, ReplayRecovery::Retry);
}

#[test]
fn replay_privacy_on_reauthorization() {
    let Some(home) = sports_home!() else { return };
    check_replay_recovery(home, ReplayRecovery::Reauthorize);
}

#[test]
fn replay_privacy_in_details_while_seeking() {
    let Some(home) = sports_home!() else { return };
    check_replay_recovery(home, ReplayRecovery::Seeking);
}

fn check_replay_recovery(home: crate::isolated::Home, scenario: ReplayRecovery) {
    let server = streams();
    let guide = iptv_app::generated_sports_guide(crate::support::now());
    let mut fixture =
        crate::sports_playback::scored_replay_fixture(home, &server, guide, |path, source| {
            if matches!(scenario, ReplayRecovery::CancelPin) {
                lock(&server, path, source, &["Local C".to_owned()]);
            }
        });
    let app = &mut fixture.app;

    open_rail_item(app, "Sports hub");
    wait_text(app, "sports-focused-event", CURRENT_GAME);
    step(app.press("role:button[Show scores]"));
    step(app.wait_for("role:button[Hide scores]"));
    let before_ready = matches!(
        scenario,
        ReplayRecovery::CancelPin
            | ReplayRecovery::RetryBeforeReady
            | ReplayRecovery::SeekBeforeReady
    );
    if before_ready {
        let before = iptv_app::player_opens(0);
        select(app);
        wait_open(app, before);
        step(app.press("id:sports-preview"));
        step(app.wait_for_gone("id:sports-screen", WAIT));
        step(app.press_key("enter"));
        step(app.wait_for("id:play-bar-details"));
        step(app.press("id:play-bar-details"));
    } else {
        step(app.press_key("m"));
    }
    let tokens = record_tokens(app);
    let before = iptv_app::player_opens(0);
    wait_panel_title(app, CURRENT_GAME);
    step(app.press("id:menu-panel >> role:menuitem[/^Start from beginning/]"));
    if before_ready {
        step(app.wait_outside("initial replay published", WAIT, || {
            iptv_app::player_opens(0) > before
        }));
    } else {
        wait_open(app, before);
        step(app.wait_for_gone("id:sports-screen", WAIT));
    }
    let original = tokens.wait(app, "replay published", WAIT, |t| !t.is_empty());
    let token = *original.last().unwrap();
    let before = iptv_app::player_opens(0);
    match scenario {
        ReplayRecovery::CancelPin => {
            step(app.press_key("up"));
            step(app.run_for(DELAY));
            step(app.wait_for(PIN_PROMPT));
            step(app.press("id:parental-cancel"));
            step(app.wait_for_gone(PIN_PROMPT, WAIT));
            send(app, "state", json!({"state":"ready","token":token}));
            step(app.press_key("i"));
            step(app.wait_for("id:player-card >> text:/Channel [0-9]+/"));
            assert_eq!(iptv_app::player_opens(0), before);
            assert!(!app.screen().matches("id:game-check").unwrap());
            assert!(
                !app.screen()
                    .matches("id:player-card >> text:/Local B 2:1/")
                    .unwrap(),
                "cancelled replacement leaked replay score"
            );
            return;
        }
        ReplayRecovery::RetryBeforeReady | ReplayRecovery::Retry => {
            send(
                app,
                "error",
                json!({"code":"ERROR_CODE_PARSING_MANIFEST_MALFORMED","token":token}),
            );
            step(app.wait_for("id:player-retry"));
            step(app.press("id:player-retry"));
            wait_open(app, before);
            step(app.wait_for_gone("id:player-retry", WAIT));
        }
        ReplayRecovery::Reauthorize => {
            send(app, "reauthorize", json!({"token": token, "allowed": true}));
            step(app.run_for(DELAY));
            wait_open(app, before);
        }
        ReplayRecovery::Seeking | ReplayRecovery::SeekBeforeReady => {
            step(app.press_key("i"));
            step(app.wait_for("id:player-card >> text:/Channel [0-9]+/"));
            step(app.press_key("right"));
            step(app.wait_for("id:player-time-line >> text:/^⇢/"));
            step(app.press_key("enter"));
            // Hold native Ready until after inspecting Details.
            step(app.wait_outside("seek published", WAIT, || {
                iptv_app::player_opens(0) > before
            }));
        }
    }
    let current = tokens.wait(app, "replacement replay published", WAIT, |values| {
        values.last().is_some_and(|current| *current != token)
    });
    // A delayed refusal for the previous transport cannot stop its replacement.
    send(app, "reauthorize", json!({"token":token,"allowed":false}));
    assert!(iptv_app::player_has_source(0));
    if matches!(
        scenario,
        ReplayRecovery::Seeking | ReplayRecovery::SeekBeforeReady
    ) {
        // These scenarios opened the card to seek; the others never did.
        step(app.wait_for("id:player-card"));
        step(app.back());
        step(app.wait_for_gone("id:player-card", WAIT));
    }
    step(app.press_key("enter"));
    step(app.wait_for("id:play-bar-details"));
    step(app.wait_for("id:play-bar-layer >> text:/Channel [0-9]+/"));
    // The stale refusal had time to land before the replacement showed.
    assert!(iptv_app::player_has_source(0));
    assert!(
        !app.screen()
            .matches("id:play-bar-layer >> text:/Local B 2:1/")
            .unwrap(),
        "score leaked after recovery"
    );
    step(app.press("id:play-bar-details"));
    wait_panel_title(app, CURRENT_GAME);
    assert!(
        !app.screen()
            .matches("id:menu-panel >> role:menuitem[/Local B 2:1/]")
            .unwrap()
    );
    if matches!(
        scenario,
        ReplayRecovery::Seeking | ReplayRecovery::SeekBeforeReady
    ) {
        send(
            app,
            "state",
            json!({"state":"ready","token":current.last().unwrap()}),
        );
    }
    step(app.back());
    step(app.wait_for_gone("id:menu-title", WAIT));
    step(app.back());
    wait_text(app, "sports-focused-event", CURRENT_GAME);
    step(app.wait_for("role:button[Hide scores]"));
}

#[test]
fn ordinary_tv_enters_history_before_ready() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let mut fixture = launch(&server, home, true, &[]);
    let app: &mut Headless = &mut fixture.app;
    let opens = iptv_app::player_opens(0);
    let preparation = iptv_app::hold_source_preparation();
    step(app.press("id:guide-ui >> label:/Local A/"));
    step(app.run_for(DELAY));
    step(app.wait_outside("ordinary channel admitted", WAIT, || {
        preparation.wait_entered(Duration::ZERO)
    }));
    let store = crate::isolated::open_database(&fixture.path).unwrap();
    step(
        app.wait_outside("ordinary play persisted before publication", WAIT, || {
            !store
                .recent(Some(fixture.source), None, 1)
                .unwrap()
                .is_empty()
        }),
    );
    drop(preparation);
    wait_open(app, opens);
    assert_live_plays(fixture, &["Local A"]);
}

#[test]
fn a_published_game_without_ready_has_no_recent_play() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let mut fixture = launch(&server, home, true, &[]);
    let app: &mut Headless = &mut fixture.app;
    let tokens = record_tokens(app);
    open_rail_item(app, "Sports hub");
    wait_text(app, "sports-focused-event", CURRENT_GAME);
    select(app);
    tokens.wait(app, "game published without Ready", WAIT, |tokens| {
        !tokens.is_empty()
    });
    assert_live_plays(fixture, &[]);
}

#[test]
fn clearing_recent_during_a_switch_keeps_the_game_that_starts_later() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let mut fixture = launch(&server, home, false, &[]);
    let app: &mut Headless = &mut fixture.app;
    start_summit_before_ready(app);
    open_recent_strip(app);
    step(app.wait_for("id:recent-strip-channel >> text:Local B"));
    step(app.press("id:recent-strip-clear"));
    step(app.wait_for_gone("id:recent-strip-channel", WAIT));
    step(app.back());
    step(app.wait_for_gone("id:recent-strip", WAIT));

    send(app, "state", json!({"state": "ready"}));
    step(app.wait_for("id:game-check >> text:Is this Red Valley – Summit?"));
    assert_live_plays(fixture, &["Local C"]);
}

#[test]
fn settings_clear_history_keeps_the_playing_source_and_the_pending_game() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let mut fixture = launch(&server, home, true, &[]);
    let app = &mut fixture.app;
    let source = record_live_source(app);
    let opens = watch_from_the_hub(app);
    wait_text(app, "player-banner-game", CURRENT_GAME);
    let playing = source.wait(app, "Local B published", WAIT, |s| {
        s["url"] == server.url("/b.m3u8") && s["token"].is_u64()
    });
    let token = playing["token"].as_u64().unwrap();
    let store = crate::isolated::open_database(&fixture.path).unwrap();
    let recent = || store.recent(Some(fixture.source), None, 1).unwrap();
    step(app.wait_outside("Local B saved", WAIT, || !recent().is_empty()));

    // Open Settings over the guide while Local B still owns the player.
    open_live_games(app);
    let preparation = iptv_app::hold_source_preparation();
    step(app.press("id:recent-strip >> label:/^Red Valley versus Summit,/"));
    step(app.wait_for_gone("id:recent-strip", WAIT));
    step(app.wait_outside("Local C is preparing", WAIT, || {
        preparation.wait_entered(Duration::ZERO)
    }));
    open_recent_strip(app);
    step(app.press("id:recent-strip-guide"));
    crate::personalization::open_program_menu(app);
    step(app.press("id:menu-panel >> role:menuitem[Settings]"));
    step(app.press("id:settings-content >> text:Clear history"));
    step(app.press("id:settings-editor >> role:button[Clear history]"));
    step(app.wait_outside("Settings cleared Local B", WAIT, || recent().is_empty()));
    drop(store);
    step(app.press("id:settings-content >> role:button[Close]"));
    step(app.wait_for_gone("id:settings-screen", WAIT));
    assert!(iptv_app::player_has_source(0));
    assert_eq!(iptv_app::player_opens(0), opens);
    source.never("Settings replaced Local B", |s| s["token"] != token);

    drop(preparation);
    let next = ready_live_source(app, &source, Some(token), &server.url("/c.m3u8"));
    wait_text(app, "player-banner-game", OTHER_GAME);
    // Without the session reset the banner offers Right back to Local B.
    assert_eq!(texts(app, "player-banner-hint"), ["Hold OK for Live games"]);
    let requests = iptv_app::main_tune_requests();
    step(app.remote_tap(RemoteKey::Right));
    assert_eq!(iptv_app::main_tune_requests(), requests);
    source.never("Previous replaced Local C", |s| s["token"] != next);
    assert_live_plays(fixture, &["Local C"]);
}

#[test]
fn a_failed_strip_game_leaves_the_last_played_game_on_previous() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let mut fixture = launch(&server, home, false, &[]);
    let app: &mut Headless = &mut fixture.app;
    start_summit_before_ready(app);
    send(
        app,
        "error",
        json!({"code": "ERROR_CODE_PARSING_MANIFEST_MALFORMED"}),
    );
    step(app.wait_for("id:player-retry"));
    assert!(!app.screen().matches("id:game-check").unwrap());
    let opens = iptv_app::player_opens(0);
    step(app.press_key("right"));
    wait_open(app, opens);
    wait_text(app, "player-banner-game", CURRENT_GAME);
    assert!(!app.screen().matches("id:game-check").unwrap());
    assert_live_plays(fixture, &["Local B"]);
}

#[test]
fn only_the_last_game_to_start_enters_history_and_announces_once() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let guide = two_live_games(crate::support::now(), false).replace(
        "<title>Generated live</title><category>News</category>",
        "<title>Milltown vs Bayview</title><category>NBA</category><live/>",
    );
    let mut fixture = launch_prepared(home, &server, false, guide, |_, _| {}, |_| {});
    let app: &mut Headless = &mut fixture.app;
    let opens = iptv_app::player_opens(0);
    open_rail_item(app, "Sports hub");
    step(app.press("id:sports-game >> text:Northport – Lake City >> nth=0"));
    step(app.run_for(DELAY));
    wait_open(app, opens);
    step(app.press("id:sports-preview"));
    wait_text(app, "player-banner-game", CURRENT_GAME);
    let tokens = record_tokens(app);
    open_live_games(app);
    step(app.press("id:recent-strip >> label:/^Red Valley versus Summit,/"));
    step(app.wait_for_gone("id:recent-strip", WAIT));
    let published = tokens.wait(app, "Summit published but not ready", WAIT, |t| {
        !t.is_empty()
    });
    let summit = *published.last().unwrap();

    // Summit is still the published stream. Its token can pass the native
    // gate even though the viewer has already chosen a different game.
    open_recent_strip(app);
    let preparation = iptv_app::hold_source_preparation();
    step(app.press("id:recent-strip >> label:/^Milltown versus Bayview,/"));
    step(app.wait_outside("Milltown is preparing", WAIT, || {
        preparation.wait_entered(Duration::ZERO)
    }));
    send(app, "state", json!({"state": "ready", "token": summit}));
    assert!(!app.screen().matches("id:game-check").unwrap());
    assert!(!has_text(app.screen(), "player-banner-game", OTHER_GAME));

    drop(preparation);
    let published = tokens.wait(app, "Milltown published", WAIT, |t| {
        t.last().is_some_and(|token| *token != summit)
    });
    let winner = *published.last().unwrap();
    let speech = record_announcements(app);
    let announcement = "Now playing Milltown versus Bayview on ";
    send(app, "state", json!({"state": "ready", "token": winner}));
    wait_text(app, "player-banner-game", "Milltown – Bayview");
    speech.wait(app, "the new game was announced", WAIT, |lines| {
        lines.iter().any(|line| line.starts_with(announcement))
    });
    for state in ["ready", "buffering", "ready"] {
        send(app, "state", json!({"state": state, "token": winner}));
    }
    speech.never("the new game was announced twice", |lines| {
        lines
            .iter()
            .filter(|line| line.starts_with(announcement))
            .count()
            > 1
    });
    assert_eq!(
        texts(app, "player-banner-hint"),
        ["Hold OK for Live games · Right: back to Northport – Lake City"]
    );
    assert_live_plays(fixture, &["Local A", "Local B"]);
}

#[test]
fn an_explicit_switch_supersedes_a_game_reauthorization_in_progress() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let mut fixture = launch(&server, home, true, &[]);
    let app: &mut Headless = &mut fixture.app;
    let tokens = record_tokens(app);
    let opens = watch_from_the_hub(app);
    wait_text(app, "player-banner-game", CURRENT_GAME);
    let original = tokens.wait(app, "initial feed published", WAIT, |t| !t.is_empty());
    let requests = iptv_app::main_tune_requests();
    let preparation = iptv_app::hold_source_preparation();
    let finished =
        iptv_app::watch_playback_continuation(0, iptv_app::PlaybackContinuation::LivePreparation);
    send(
        app,
        "reauthorize",
        json!({"token": original.last().unwrap(), "allowed": true}),
    );
    step(app.run_for(DELAY));
    step(
        app.wait_outside("the original game is reauthorizing", WAIT, || {
            preparation.wait_entered(Duration::ZERO)
        }),
    );
    open_live_games(app);
    step(app.press_key("enter"));
    step(app.wait_for_gone("id:recent-strip", WAIT));
    drop(preparation);
    step(app.wait_outside("the old preparation returned", WAIT, || {
        finished.load(Ordering::Acquire)
    }));
    wait_open(app, opens);
    wait_text(app, "player-banner-game", OTHER_GAME);
    assert_eq!(iptv_app::player_opens(0), opens + 1);
    assert_eq!(iptv_app::main_tune_requests(), requests + 1);
    assert_live_plays(fixture, &["Local C", "Local B"]);
}

#[test]
fn unverified_game_waits_for_its_native_session_and_retires_on_failure() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let mut fixture = launch(&server, home, false, &[]);
    let app: &mut Headless = &mut fixture.app;
    let tokens = record_tokens(app);
    let opens = watch_from_the_hub(app);
    let old_tokens = tokens.wait(app, "the original player's source token", WAIT, |tokens| {
        !tokens.is_empty()
    });
    let original_token = *old_tokens.last().unwrap();
    open_live_games(app);
    step(app.press_key("enter"));
    step(
        app.wait_outside("the candidate reached the native player", WAIT, || {
            iptv_app::player_opens(0) > opens
        }),
    );
    tokens.wait(
        app,
        "a different native source token is published",
        WAIT,
        |tokens| tokens.last().is_some_and(|token| *token != original_token),
    );
    assert!(!app.screen().matches("id:game-check").unwrap());
    send(
        app,
        "state",
        json!({"state": "ready", "token": original_token}),
    );
    assert!(!app.screen().matches("id:game-check").unwrap());

    send(
        app,
        "error",
        json!({"code": "ERROR_CODE_PARSING_MANIFEST_MALFORMED"}),
    );
    step(app.wait_for("text:This stream's format isn't supported."));
    step(app.wait_for("id:player-retry"));
    let opens = iptv_app::player_opens(0);
    step(app.press("id:player-retry"));
    wait_open(app, opens);
    step(app.wait_for_gone("id:player-retry", WAIT));
    assert!(!app.screen().matches("id:game-check").unwrap());
    assert!(!app.screen().matches("id:game-unverified-tag").unwrap());
    // Manual retry plays the channel, without reviving its game question.
    assert_live_plays(fixture, &["Local C", "Local B"]);
}

#[test]
fn retry_after_a_canceled_zap_records_the_channel_without_reviving_the_game() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let mut fixture = launch(&server, home, false, &["Local A"]);
    let app: &mut Headless = &mut fixture.app;
    let source = record_live_source(app);
    start_summit_before_ready(app);
    let channel = server.url("/c.m3u8");
    let published = source.wait(app, "Local C is loading", WAIT, |s| {
        s["url"] == channel && s["token"].is_u64()
    });
    let token = published["token"].as_u64().unwrap();

    // Channel Up retires the game, but canceling the PIN leaves C on screen.
    step(app.press_key("up"));
    step(app.run_for(DELAY));
    step(app.wait_for(PIN_PROMPT));
    step(app.press("id:parental-cancel"));
    step(app.wait_for_gone(PIN_PROMPT, WAIT));
    send(
        app,
        "error",
        json!({"code": "ERROR_CODE_PARSING_MANIFEST_MALFORMED", "token": token}),
    );
    step(app.press("id:player-retry"));
    let retry = ready_live_source(app, &source, Some(token), &channel);
    step(app.wait_for_gone("id:player-retry", WAIT));
    send(app, "state", json!({"state": "ready", "token": retry}));
    assert!(!app.screen().matches("id:game-check").unwrap());
    assert!(!app.screen().matches("id:game-unverified-tag").unwrap());
    assert_live_plays(fixture, &["Local C", "Local B"]);
}

#[test]
fn an_unverified_game_can_be_confirmed_after_background_retry_recovers() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let mut fixture = launch(&server, home, false, &[]);
    let app: &mut Headless = &mut fixture.app;
    let opens = watch_from_the_hub(app);
    open_live_games(app);
    step(app.press_key("enter"));
    step(
        app.wait_outside("first candidate source reached the player", WAIT, || {
            iptv_app::player_opens(0) > opens
        }),
    );
    let policy = iptv_presentation::playback_health::RetryPolicy::default();
    for attempt in 1..=policy.max_attempts + 1 {
        let opens = iptv_app::player_opens(0);
        send(
            app,
            "error",
            json!({"code": "ERROR_CODE_IO_NETWORK_CONNECTION_FAILED"}),
        );
        if attempt <= policy.max_attempts {
            step(app.run_for(Duration::from_millis(policy.live_delay_ms(attempt))));
            step(app.wait_outside("fast retry reached the player", WAIT, || {
                iptv_app::player_opens(0) > opens
            }));
        }
    }
    step(app.wait_for("text:/· still trying$/"));
    let opens = iptv_app::player_opens(0);
    step(app.run_for(Duration::from_millis(policy.background_delay_ms)));
    wait_open(app, opens);
    step(app.wait_for("id:game-check >> text:Is this Red Valley – Summit?"));
    assert_live_plays(fixture, &["Local C", "Local B"]);
}

#[test]
fn back_to_the_hub_cancels_a_game_preparing_from_the_strip() {
    let Some(home) = sports_home!() else { return };
    back_cancels_preparation(home, true);
}

#[test]
fn back_to_the_hub_cancels_an_unverified_game_that_is_preparing() {
    let Some(home) = sports_home!() else { return };
    back_cancels_preparation(home, false);
}

fn back_cancels_preparation(home: crate::isolated::Home, verified: bool) {
    let server = streams();
    let mut fixture = launch(&server, home, verified, &[]);
    let app: &mut Headless = &mut fixture.app;
    let original_opens = watch_from_the_hub(app);
    wait_text(app, "player-banner-game", CURRENT_GAME);
    open_live_games(app);
    let sources = crate::recorded::Recorded::<Vec<String>>::default();
    let observed = sources.clone();
    app.observe(move |_, batch| {
        for item in &batch.items {
            if let nsh_core::MountItem::ComponentProps { props, .. } = item {
                for (name, source) in props {
                    if name.as_ref() == "source"
                        && let Some(source) = source.as_ref().map(crate::support::upstream_source)
                        && let Some(url) = source["url"].as_str()
                    {
                        observed.record(|sources| sources.push(url.to_owned()));
                    }
                }
            }
        }
    });
    let preparation = iptv_app::hold_source_preparation();
    let finished =
        iptv_app::watch_playback_continuation(0, iptv_app::PlaybackContinuation::LivePreparation);
    step(app.press_key("enter"));
    step(app.wait_outside("the second game is preparing", WAIT, || {
        preparation.wait_entered(Duration::ZERO)
    }));
    step(app.back());
    wait_text(app, "sports-focused-event", CURRENT_GAME);
    drop(preparation);
    step(
        app.wait_outside("the second game's preparation completed", WAIT, || {
            finished.load(Ordering::Acquire)
        }),
    );
    app.settle();
    sources.never("the canceled game never reaches the player", |sources| {
        sources.iter().any(|url| url.ends_with("/c.m3u8"))
    });
    assert!(has_text(app.screen(), "sports-focused-event", CURRENT_GAME));
    if !verified {
        wait_open(app, original_opens);
        assert_previous_stays_unchanged(app);
    }
}

fn record_live_source(app: &mut Headless) -> crate::recorded::Recorded<serde_json::Value> {
    let player = crate::vod_library::player(app);
    let source = crate::recorded::Recorded::<serde_json::Value>::default();
    let observed = source.clone();
    app.observe(move |_, batch| {
        for item in &batch.items {
            if let nsh_core::MountItem::ComponentProps { id, props } = item
                && *id == player
            {
                for (name, value) in props {
                    if name.as_ref() == "source"
                        && let Some(value) = value
                    {
                        observed.record(|source| *source = crate::support::upstream_source(value));
                    }
                }
            }
        }
    });
    source
}

/// Wait for a new native token, then check which channel actually opened.
fn ready_live_source(
    app: &mut Headless,
    source: &crate::recorded::Recorded<serde_json::Value>,
    previous: Option<u64>,
    expected: &str,
) -> u64 {
    let next = source.wait(app, "new live feed published", WAIT, |s| {
        s["token"].is_u64() && s["token"].as_u64() != previous
    });
    assert_eq!(next["url"], expected);
    let token = next["token"].as_u64().unwrap();
    send(app, "state", json!({"state": "ready", "token": token}));
    token
}

#[test]
fn reauthorizing_the_preview_cannot_replace_a_game_in_the_switch_delay() {
    let Some(home) = sports_home!() else { return };
    reauthorize_during_switch(home, false);
}

#[test]
fn reauthorizing_the_preview_resumes_it_if_the_switch_is_canceled() {
    let Some(home) = sports_home!() else { return };
    reauthorize_during_switch(home, true);
}

fn reauthorize_during_switch(home: crate::isolated::Home, cancel: bool) {
    let server = streams();
    let mut fixture = launch(&server, home, true, &[]);
    let app: &mut Headless = &mut fixture.app;
    let source = record_live_source(app);
    open_rail_item(app, "Sports hub");
    wait_text(app, "sports-focused-event", CURRENT_GAME);
    select(app);
    let preview = ready_live_source(app, &source, None, &server.url("/b.m3u8"));
    let opens = iptv_app::player_opens(0);

    // Local B still owns the native surface while the hub delays the Local C tune.
    step(app.press("id:sports-timeline >> role:cell[/^Red Valley – Summit/] >> nth=0"));
    wait_text(app, "sports-focused-event", OTHER_GAME);
    assert_eq!(iptv_app::player_opens(0), opens);
    send(
        app,
        "reauthorize",
        json!({"token": preview, "allowed": true}),
    );
    if cancel {
        step(app.back());
        step(app.wait_for_gone("id:sports-screen", WAIT));
    }
    step(app.run_for(DELAY));

    let expected = if cancel { "/b.m3u8" } else { "/c.m3u8" };
    ready_live_source(app, &source, Some(preview), &server.url(expected));
    if !cancel {
        step(app.press("id:sports-preview"));
        wait_text(app, "player-banner-game", OTHER_GAME);
    }
    assert_eq!(iptv_app::player_opens(0), opens + 1);
}

#[test]
fn reauthorizing_an_ordinary_channel_cannot_displace_a_game_in_preparation() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let mut fixture = launch(&server, home, true, &[]);
    let app: &mut Headless = &mut fixture.app;
    let source = record_live_source(app);
    step(app.press("id:guide-row >> label:Local A"));
    step(app.run_for(DELAY));
    let ordinary = ready_live_source(app, &source, None, &server.url("/a.m3u8"));
    let opens = iptv_app::player_opens(0);
    let requests = iptv_app::main_tune_requests();

    open_rail_item(app, "Sports hub");
    wait_text(app, "sports-focused-event", CURRENT_GAME);
    let preparation = iptv_app::hold_source_preparation();
    let finished =
        iptv_app::watch_playback_continuation(0, iptv_app::PlaybackContinuation::LivePreparation);
    select(app);
    step(app.wait_outside("Local B is preparing", WAIT, || {
        preparation.wait_entered(Duration::ZERO)
    }));

    // Reopening Local A here would change the session under Local B's reservation.
    send(
        app,
        "reauthorize",
        json!({"token": ordinary, "allowed": true}),
    );
    drop(preparation);
    step(app.wait_outside("Local B preparation returned", WAIT, || {
        finished.load(Ordering::Acquire)
    }));
    assert_eq!(iptv_app::main_tune_requests(), requests + 1);
    ready_live_source(app, &source, Some(ordinary), &server.url("/b.m3u8"));
    step(app.press("id:sports-preview"));
    wait_text(app, "player-banner-game", CURRENT_GAME);
    assert_eq!(iptv_app::player_opens(0), opens + 1);
}

#[test]
fn back_restores_the_original_game_while_a_verified_source_is_loading() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let mut fixture = launch(&server, home, true, &[]);
    let app: &mut Headless = &mut fixture.app;
    let opens = watch_from_the_hub(app);
    wait_text(app, "player-banner-game", CURRENT_GAME);
    open_live_games(app);
    step(app.press_key("enter"));
    step(
        app.wait_outside("the replacement reached native before Ready", WAIT, || {
            iptv_app::player_opens(0) > opens
        }),
    );
    let replacement_opens = iptv_app::player_opens(0);
    step(app.back());
    wait_text(app, "sports-focused-event", CURRENT_GAME);
    wait_open(app, replacement_opens);
    assert_previous_stays_unchanged(app);
}

#[test]
fn back_before_ready_retires_the_published_unverified_game() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let mut fixture = launch(&server, home, false, &[]);
    let app: &mut Headless = &mut fixture.app;
    let source = record_live_source(app);
    start_summit_before_ready(app);
    let summit = server.url("/c.m3u8");
    let published = source.wait(app, "Local C published before Ready", WAIT, |s| {
        s["url"] == summit && s["token"].is_u64()
    });
    let canceled = published["token"].as_u64().unwrap();

    // Deliver the late Ready before the restored feed can replace Local C's token.
    let restore = iptv_app::hold_source_preparation();
    step(app.back());
    wait_text(app, "sports-focused-event", CURRENT_GAME);
    step(app.wait_outside("Local B is being restored", WAIT, || {
        restore.wait_entered(Duration::ZERO)
    }));
    send(app, "state", json!({"state": "ready", "token": canceled}));
    assert!(!app.screen().matches("id:game-check").unwrap());
    assert!(has_text(app.screen(), "sports-focused-event", CURRENT_GAME));

    drop(restore);
    ready_live_source(app, &source, Some(canceled), &server.url("/b.m3u8"));
    assert_previous_stays_unchanged(app);
    assert!(!app.screen().matches("id:game-check").unwrap());
    assert!(!app.screen().matches("id:game-unverified-tag").unwrap());
}

#[test]
fn right_returns_to_the_last_played_channel_while_a_game_loads() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let mut fixture = launch(&server, home, false, &[]);
    let app: &mut Headless = &mut fixture.app;
    let opens = watch_from_the_hub(app);
    wait_text(app, "player-banner-game", CURRENT_GAME);
    open_live_games(app);
    step(app.press_key("enter"));
    step(
        app.wait_outside("the candidate reached native before Ready", WAIT, || {
            iptv_app::player_opens(0) > opens
        }),
    );
    let opens = iptv_app::player_opens(0);
    step(app.press_key("right"));
    wait_open(app, opens);
    wait_text(app, "player-banner-game", CURRENT_GAME);
}

fn assert_previous_stays_unchanged(app: &mut Headless) {
    step(app.press("id:sports-preview"));
    wait_text(app, "player-banner-game", CURRENT_GAME);
    let tunes = iptv_app::main_tune_requests();
    step(app.press_key("right"));
    assert_eq!(
        iptv_app::main_tune_requests(),
        tunes,
        "the canceled channel must never become Previous"
    );
}

#[test]
fn the_strip_and_live_panel_hide_relocked_channels_in_the_cached_snapshot() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let mut fixture = launch(&server, home, false, &["Local B", "Local C"]);
    let app: &mut Headless = &mut fixture.app;
    play_locked_summit(app);
    let release = crate::sports_playback::hold_analysis(app);
    let opens = iptv_app::player_opens(0);
    step(app.press_key("up"));
    step(app.run_for(DELAY));
    wait_open(app, opens);
    step(app.wait_for("id:player-banner >> text:/Local A/"));
    open_recent_strip(app);
    assert!(!app.screen().matches("id:recent-strip-game").unwrap());
    assert!(
        !app.screen()
            .matches("id:recent-strip-games-summary")
            .unwrap()
    );
    step(app.press("id:recent-strip-guide"));
    step(app.wait_for_gone("id:recent-strip", WAIT));
    open_rail_item(app, "Sports hub");
    wait_text(app, "sports-focused-event", CURRENT_GAME);
    step(app.remote_tap(RemoteKey::Menu));
    wait_panel_title(app, CURRENT_GAME);
    assert!(
        !app.screen()
            .matches("id:menu-panel >> role:menuitem[/Local B/]")
            .unwrap(),
        "the cached verified feed is protected again"
    );
    release
        .send(())
        .expect("analysis hold expired during cached Sports checks");
}

#[test]
fn verified_channels_offer_no_answer_to_forget_and_keep_playing() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let mut fixture = launch(&server, home, true, &[]);
    let app: &mut Headless = &mut fixture.app;
    open_rail_item(app, "Sports hub");
    wait_text(app, "sports-focused-event", CURRENT_GAME);
    step(app.back());
    step(app.wait_for_gone("id:sports-screen", WAIT));
    let opens = iptv_app::player_opens(0);
    step(app.press("id:guide-ui >> label:/Local A/"));
    step(app.run_for(DELAY));
    wait_open(app, opens);
    step(app.press("id:guide-preview"));
    step(app.wait_for("id:player-banner >> text:/Local A/"));
    open_recent_strip(app);
    let game = "id:recent-strip >> label:/Northport versus Lake City, Live, Local B/";
    step(app.wait_for(game));
    let opens = iptv_app::player_opens(0);
    step(app.press(game));
    wait_open(app, opens);
    let opens = iptv_app::player_opens(0);
    wait_text(app, "player-banner-game", CURRENT_GAME);
    step(app.press_key("i"));
    wait_text(app, "player-card-game", "Live · On your channels");
    step(app.press_key("i"));
    wait_text(app, "menu-title", CURRENT_GAME);
    let channel = "id:menu-panel >> role:menuitem[/^Local B.*Verified$/]";
    step(app.wait_for(channel));
    step(app.press_key("m"));
    step(app.wait_for_gone("id:menu-title", WAIT));
    wait_text(app, "player-card-game", "Live · On your channels");
    step(app.wait_for("id:player-card >> text:/Local B$/"));
    assert_eq!(iptv_app::player_opens(0), opens);
    assert!(iptv_app::player_has_source(0));
}

#[test]
fn the_playing_tile_names_the_channel_selected_in_details() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let now = crate::support::now();
    let guide = iptv_app::generated_sports_guide(now);
    let first = guide.find("<programme channel=\"b\"").unwrap();
    let last = first + guide[first..].find("</programme>").unwrap() + "</programme>".len();
    let duplicate = guide[first..last].replace("channel=\"b\"", "channel=\"c\"");
    let guide = guide.replace("</tv>", &format!("{duplicate}</tv>"));
    let mut fixture = launch_prepared(home, &server, false, guide, |_, _| {}, |_| {});
    let app: &mut Headless = &mut fixture.app;
    open_rail_item(app, "Sports hub");
    wait_text(app, "sports-focused-event", CURRENT_GAME);
    step(app.press_key("m"));
    wait_text(app, "menu-title", CURRENT_GAME);
    let opens = iptv_app::player_opens(0);
    step(app.press("id:menu-panel >> role:menuitem[/^Local C/]"));
    wait_open(app, opens);
    wait_text(app, "player-banner-where", "Live · On your channels");
    open_live_games(app);
    assert!(
        app.screen()
            .matches(
                "id:recent-strip >> label:/Northport versus Lake City, Live, Local C, Playing/"
            )
            .unwrap()
    );
}

#[test]
fn right_after_disabling_sports_shows_the_ordinary_channel_banner() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let mut fixture = launch_prepared(
        home,
        &server,
        false,
        two_live_games(crate::support::now(), false),
        |path, _| {
            let file = path.parent().unwrap().join("settings.json");
            let (mut settings, _) =
                iptv_settings::Settings::from_json(&std::fs::read_to_string(&file).unwrap())
                    .unwrap();
            settings
                .set("sports.enabled", iptv_settings::Value::Bool(true))
                .unwrap();
            std::fs::write(file, settings.to_json_string()).unwrap();
        },
        |_| {},
    );
    let app: &mut Headless = &mut fixture.app;
    ask_about_summit(app);
    step(app.back());
    wait_text(app, "game-unverified-tag", "Not verified");
    let opens = iptv_app::player_opens(0);
    step(app.press_key("up"));
    step(app.run_for(DELAY));
    wait_open(app, opens);
    step(app.wait_for("id:player-banner >> text:/Local A/"));
    step(app.back());
    step(app.back());
    step(app.wait_for("id:sports-screen"));
    step(app.back());
    step(app.wait_for_gone("id:sports-screen", WAIT));
    open_rail_item(app, "Settings");
    step(app.press("id:settings-content >> role:tab[Sports]"));
    let switch = "id:settings-content >> role:switch[/^Sports Hub/]";
    step(app.wait_for(switch));
    step(app.press(switch));
    step(app.wait_until("Sports is disabled", WAIT, |screen| {
        screen
            .accessibility_state(switch)
            .is_ok_and(|state| state.checked == Some(nsh_core::Checked::False))
    }));
    step(app.press("id:settings-content >> role:button[Close]"));
    step(app.wait_for_gone("id:settings-screen", WAIT));
    step(app.press("id:guide-preview"));
    step(app.run_until(
        "any banner from entering full screen has closed",
        Duration::from_secs(15),
        |screen| {
            !screen
                .matches("id:player-banner >> text:/Local A/")
                .unwrap()
        },
    ));
    let opens = iptv_app::player_opens(0);
    step(app.press_key("right"));
    wait_open(app, opens);
    step(app.wait_for("id:player-banner >> text:/Local C/"));
    assert!(!app.screen().matches("id:player-banner-game").unwrap());
}

#[test]
fn switching_playlists_does_not_reuse_a_game_on_a_matching_local_key() {
    use iptv_providers::{
        SecretUrl,
        model::{M3uSourceConfig, Source, SourceConfig},
    };
    use iptv_store_sqlite::SourcePolicy;

    let Some(home) = sports_home!() else { return };
    let server = streams();
    let mut fixture = launch_prepared(
        home,
        &server,
        false,
        two_live_games(crate::support::now(), true),
        |path, first| {
            let mut store = crate::isolated::open_database(path).unwrap();
            let file = path.parent().unwrap().join("other.m3u");
            // Local B deliberately has the same provider-local identity as in
            // the first playlist. The second playlist has no game listing.
            let list = format!(
                "#EXTM3U\n#EXTINF:-1 tvg-id=\"b\" group-title=\"Other lineup\",Local B\n{}\n",
                server.url("/b.m3u8"),
            );
            std::fs::write(&file, &list).unwrap();
            let second = store
                .add_source(&Source {
                    name: "Other generated playlist".into(),
                    config: SourceConfig::M3u(M3uSourceConfig {
                        location: SecretUrl::new(file.to_string_lossy()),
                        user_agent: None,
                        referrer: None,
                        origin: None,
                    }),
                })
                .unwrap();
            let parsed = iptv_providers::m3u::parse_m3u(&list);
            store
                .replace_catalog(second, &parsed.groups, &parsed.channels.items, &[], &[])
                .unwrap();
            store
                .set_source_policy(
                    second,
                    SourcePolicy {
                        refresh_on_start: false,
                        ..Default::default()
                    },
                )
                .unwrap();
            store.set_all_playlists(false).unwrap();
            store.set_active_source(first).unwrap();
        },
        |_| {},
    );
    let app: &mut Headless = &mut fixture.app;
    // The fixture already selected the first playlist. Requesting it again
    // can publish a second schedule during the game's switch delay, since
    // the visible header cannot tell us when that reload finishes.
    step(app.wait_for("id:guide-header-details >> text:/Synthetic personalization/"));
    watch_from_the_hub(app);
    wait_text(app, "player-banner-game", CURRENT_GAME);
    step(app.back());
    step(app.back());
    step(app.wait_for("id:sports-screen"));
    step(app.back());
    step(app.wait_for("id:guide-ui"));
    step(app.open_playlist_actions("Other generated playlist"));
    step(app.press("id:playlist-actions-list >> text:Show this playlist"));
    step(app.press("id:settings-content >> role:button[Close]"));
    step(app.wait_for("id:guide-header-details >> text:/Other generated playlist/"));
    let opens = iptv_app::player_opens(0);
    step(app.press("id:guide-ui >> label:/Local B/"));
    step(app.run_for(DELAY));
    wait_open(app, opens);
    step(app.press("id:guide-preview"));
    step(app.wait_for("id:player-banner >> text:/Local B/"));
    assert!(!app.screen().matches("id:player-banner-game").unwrap());
}

fn launch_with_public_fixtures(
    home: crate::isolated::Home,
    server: &Server,
    guide: String,
    enabled: bool,
) -> Fixture {
    launch_prepared(
        home,
        server,
        false,
        guide,
        move |path, _| {
            let file = path.parent().unwrap().join("settings.json");
            let (mut settings, _) =
                iptv_settings::Settings::from_json(&std::fs::read_to_string(&file).unwrap())
                    .unwrap();
            settings
                .set("guide.espn_fixtures", iptv_settings::Value::Bool(enabled))
                .unwrap();
            std::fs::write(file, settings.to_json_string()).unwrap();
        },
        |_| {},
    )
}

fn open_strip_on_local_a(app: &mut Headless) {
    let opens = iptv_app::player_opens(0);
    step(app.press("id:guide-ui >> label:/Local A/"));
    step(app.run_for(DELAY));
    wait_open(app, opens);
    step(app.press("id:guide-preview"));
    step(app.wait_for("id:player-banner >> text:/Local A/"));
    open_recent_strip(app);
}

#[test]
fn the_strip_shows_the_count_when_the_live_game_has_no_channel() {
    fn here() {}
    let Some(home) = crate::isolated::run_with_env(
        std::any::type_name_of_val(&here),
        &[
            ("PATINA_SPORTS_HUB", "1"),
            ("PATINA_TEST_SPORTS_FIXTURES", "1"),
        ],
    ) else {
        return;
    };
    let server = streams();
    let guide = iptv_app::generated_sports_guide(crate::support::now())
        .replace("Northport vs Lake City", "Generated bulletin")
        .replace("Northport vs Summit", "Generated upcoming");
    let mut fixture = crate::sports_playback::launch_prepared_waiting_for(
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
        "id:guide-ui >> text:/Generated bulletin/",
    );
    let app: &mut Headless = &mut fixture.app;
    open_rail_item(app, "Sports hub");
    step(app.wait_for("id:sports-screen >> text:Northport – Lake City"));
    step(app.back());
    step(app.wait_for_gone("id:sports-screen", WAIT));
    open_strip_on_local_a(app);
    wait_text(
        app,
        "recent-strip-games-summary",
        "Live games, then recently watched · 1 more live game isn't on your channels",
    );
    assert!(!app.screen().matches("id:recent-strip-game").unwrap());
}

#[test]
fn the_strip_fetches_live_fixtures_without_opening_the_hub() {
    fn here() {}
    let Some(home) = crate::isolated::run_with_env(
        std::any::type_name_of_val(&here),
        &[
            ("PATINA_SPORTS_HUB", "1"),
            ("PATINA_TEST_SPORTS_FIXTURES", "1"),
        ],
    ) else {
        return;
    };
    let server = streams();
    let guide = two_live_games(crate::support::now(), true)
        .replace("Northport vs Lake City", "Generated bulletin");
    let mut fixture = launch_with_public_fixtures(home, &server, guide, true);
    let app = &mut fixture.app;
    open_strip_on_local_a(app);

    // The guide carries one live game. The other game comes only from the
    // fixture provider and can appear once the strip requests that data.
    step(app.wait_for("id:recent-strip-game >> text:Local C"));
    wait_text(
        app,
        "recent-strip-games-summary",
        "Live games, then recently watched · 1 more live game isn't on your channels",
    );
}

#[test]
fn the_strip_fetches_live_fixtures_after_visiting_another_league() {
    use nsh_core::Checked;

    fn here() {}
    let Some(home) = crate::isolated::run_with_env(
        std::any::type_name_of_val(&here),
        &[
            ("PATINA_SPORTS_HUB", "1"),
            ("PATINA_TEST_SPORTS_FIXTURES", "1"),
        ],
    ) else {
        return;
    };
    let server = streams();
    let guide = two_live_games(crate::support::now(), true).replace(
        "<title>Northport vs Lake City</title><category>NBA</category>",
        "<title>Ridgefield vs High Plains</title><category>NFL</category>",
    );
    let mut fixture = launch_with_public_fixtures(home, &server, guide, false);
    let app: &mut Headless = &mut fixture.app;
    open_rail_item(app, "Sports hub");
    step(app.press("id:sports-groups >> role:tab[NFL]"));
    wait_text(app, "sports-focused-event", "Ridgefield – High Plains");
    step(app.back());
    step(app.wait_for_gone("id:sports-screen", WAIT));

    // Enable fresh fixture data after leaving the hub, so the NBA game
    // cannot already be cached when the strip chooses its request scope.
    open_rail_item(app, "Settings");
    step(app.press("id:settings-content >> role:tab[Sports]"));
    let setting = "id:settings-content >> role:switch[/^ESPN schedules and scores/]";
    step(app.press(setting));
    step(app.wait_until("fixture data enabled", WAIT, |screen| {
        screen
            .accessibility_state(setting)
            .is_ok_and(|state| state.checked == Some(Checked::True))
    }));
    step(app.press("id:settings-content >> role:button[Close]"));
    step(app.wait_for_gone("id:settings-screen", WAIT));

    open_strip_on_local_a(app);
    wait_text(
        app,
        "recent-strip-games-summary",
        "Live games, then recently watched · 1 more live game isn't on your channels",
    );
}

#[test]
fn rejected_same_channel_game_leaves_the_original_game_on_screen() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let mut fixture = launch(&server, home, true, &[]);
    let app: &mut Headless = &mut fixture.app;
    let opens = watch_from_the_hub(app);
    wait_text(app, "player-banner-game", CURRENT_GAME);
    step(app.back());
    step(app.back());
    step(app.wait_for("id:sports-screen"));
    step(app.back());
    step(app.wait_for_gone("id:sports-screen", WAIT));

    // A guide update replaces the current listing on the same channel. The
    // existing playback still carries the original game's association.
    let guide = iptv_app::generated_sports_guide(crate::support::now())
        .replace("Northport vs Summit", "Generated upcoming")
        .replace("Northport vs Lake City", "Red Valley vs Summit");
    std::fs::write(fixture.home.path().join("sports.xml"), guide).unwrap();
    open_rail_item(app, "Settings");
    step(app.press("id:settings-content >> role:tab[TV guide data]"));
    step(app.press("id:settings-content >> text:Guide sources"));
    step(app.press("id:guide-sources-screen >> text:Update the guide now"));
    step(app.wait_for("id:guide-timeline >> text:/Red Valley vs Summit/"));
    step(app.back());
    step(app.press("id:settings-content >> role:button[Close]"));
    step(app.wait_for_gone("id:settings-screen", WAIT));
    open_rail_item(app, "Sports hub");
    wait_text(app, "sports-focused-event", OTHER_GAME);
    step(app.press_key("m"));
    wait_text(app, "menu-title", OTHER_GAME);
    // Remove the durable guide before the exact pre-playback evidence check.
    assert!(
        crate::isolated::open_database(&fixture.path)
            .unwrap()
            .delete_epg(fixture.source)
            .unwrap()
    );
    step(app.press("id:menu-panel >> role:menuitem[/^Local B/]"));
    // Rejection reopens the game panel with its notice. The reload after
    // deleting the guide removes that game from the hub, but the notice stays:
    // Back closes the panel first, then exits Sports.
    step(app.wait_for_within(
        "id:sports-empty >> text:Sports guide coverage is unavailable",
        WAIT,
    ));
    step(app.wait_for("id:menu-panel >> text:This airing changed or is unavailable"));
    step(app.back());
    step(app.wait_for_gone("id:menu-title", WAIT));
    step(app.back());
    step(app.wait_for_gone("id:sports-screen", WAIT));
    step(app.press("id:guide-preview"));
    step(app.press_key("i"));
    step(app.wait_for("id:player-card >> text:Northport – Lake City"));
    wait_text(app, "player-card-game", "Live · On your channels");
    assert_eq!(iptv_app::player_opens(0), opens);
}

#[test]
fn canceling_a_channel_pin_resumes_a_game_awaiting_reauthorization() {
    let Some(home) = sports_home!() else { return };
    reauthorize_during_channel_pin(home, false);
}

#[test]
fn granting_a_channel_pin_replaces_a_game_awaiting_reauthorization() {
    let Some(home) = sports_home!() else { return };
    reauthorize_during_channel_pin(home, true);
}

fn reauthorize_during_channel_pin(home: crate::isolated::Home, grant: bool) {
    let server = streams();
    let mut fixture = launch(&server, home, true, &["Local C"]);
    let app: &mut Headless = &mut fixture.app;
    let source = record_live_source(app);
    let opens = watch_from_the_hub(app);
    wait_text(app, "player-banner-game", CURRENT_GAME);
    let game = source.wait(app, "game playing on Local B", WAIT, |s| {
        s["url"] == server.url("/b.m3u8") && s["token"].is_u64()
    });
    let token = game["token"].as_u64().unwrap();

    // Ch+ from Local B asks for a PIN for ordinary channel Local C.
    step(app.press_key("up"));
    step(app.run_for(DELAY));
    step(app.wait_for(PIN_PROMPT));
    send(app, "reauthorize", json!({"token": token, "allowed": true}));
    if grant {
        unlock(app);
        crate::parental::wait_for_unlock(app);
    } else {
        step(app.press("id:parental-cancel"));
    }
    step(app.wait_for_gone(PIN_PROMPT, WAIT));
    step(app.run_for(DELAY));
    let expected = if grant { "/c.m3u8" } else { "/b.m3u8" };
    ready_live_source(app, &source, Some(token), &server.url(expected));
    assert_eq!(iptv_app::player_opens(0), opens + 1);
    if grant {
        assert_live_plays(fixture, &["Local C", "Local B"]);
    } else {
        assert_live_plays(fixture, &["Local B"]);
    }
}

#[test]
fn a_parked_resume_cannot_earn_history_for_a_superseded_game() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let mut fixture = launch(&server, home, true, &["Local A"]);
    let app: &mut Headless = &mut fixture.app;
    let source = record_live_source(app);
    watch_from_the_hub(app);
    open_live_games(app);
    step(app.press("id:recent-strip >> label:/^Red Valley versus Summit,/"));
    step(app.wait_for_gone("id:recent-strip", WAIT));
    let channel = server.url("/c.m3u8");
    let published = source.wait(app, "Local C is loading", WAIT, |s| {
        s["url"] == channel && s["token"].is_u64()
    });
    let token = published["token"].as_u64().unwrap();
    step(app.press_key("up"));
    step(app.run_for(DELAY));
    step(app.wait_for(PIN_PROMPT));
    send(app, "reauthorize", json!({"token": token, "allowed": true}));
    step(app.press("id:parental-cancel"));
    step(app.wait_for_gone(PIN_PROMPT, WAIT));

    // Reopening C on return from the background is not an explicit Try again.
    ready_live_source(app, &source, Some(token), &channel);
    assert_live_plays(fixture, &["Local B"]);
}

#[test]
fn opening_the_program_menu_during_the_switch_delay_resumes_the_parked_game() {
    let Some(home) = sports_home!() else { return };
    interrupt_guide_switch(home, true);
}

#[test]
fn a_newer_guide_choice_keeps_the_game_parked_through_the_switch_delay() {
    let Some(home) = sports_home!() else { return };
    interrupt_guide_switch(home, false);
}

fn interrupt_guide_switch(home: crate::isolated::Home, menu: bool) {
    let server = streams();
    let mut fixture = launch(&server, home, true, &["Local C"]);
    let app: &mut Headless = &mut fixture.app;
    let source = record_live_source(app);
    let opens = watch_from_the_hub(app);
    let channel = server.url("/b.m3u8");
    let game = source.wait(app, "Local B playing", WAIT, |s| {
        s["url"] == channel && s["token"].is_u64()
    });
    let token = game["token"].as_u64().unwrap();
    let first = iptv_runtime::boundary_delay::hold_next("store_results", "parental_check");
    step(app.press_key("up"));
    step(app.run_for(DELAY));
    step(app.wait_outside("Local C pending", WAIT, || first.is_entered()));
    send(app, "reauthorize", json!({"token": token, "allowed": true}));

    open_recent_strip(app);
    step(app.press("id:recent-strip-guide"));
    step(app.press("id:guide-row >> label:Local A"));
    if menu {
        step(app.press_key("m"));
        step(app.wait_for("id:menu-panel >> role:menuitem"));
    } else {
        // Give C a later deadline. A's timer must leave C's PIN in control.
        step(app.run_for(DELAY / 2));
        step(app.press("id:guide-row >> label:Local C"));
    }
    first.release();
    step(app.run_for(DELAY));
    if menu {
        ready_live_source(app, &source, Some(token), &channel);
        assert!(!app.screen().matches(PIN_PROMPT).unwrap());
    } else {
        step(app.wait_for(PIN_PROMPT));
        assert_eq!(iptv_app::player_opens(0), opens);
        unlock(app);
        crate::parental::wait_for_unlock(app);
        step(app.wait_for_gone(PIN_PROMPT, WAIT));
        ready_live_source(app, &source, Some(token), &server.url("/c.m3u8"));
    }
    assert_eq!(iptv_app::player_opens(0), opens + 1);
    let history: &[&str] = if menu {
        &["Local B"]
    } else {
        &["Local C", "Local B"]
    };
    assert_live_plays(fixture, history);
}

#[test]
fn zapping_back_to_the_parked_game_resumes_it_without_another_pin() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let mut fixture = launch(&server, home, true, &["Local A", "Local C"]);
    let app: &mut Headless = &mut fixture.app;
    let source = record_live_source(app);
    let opens = watch_from_the_hub(app);
    let channel = server.url("/b.m3u8");
    let game = source.wait(app, "Local B playing", WAIT, |s| {
        s["url"] == channel && s["token"].is_u64()
    });
    let token = game["token"].as_u64().unwrap();
    let first = iptv_runtime::boundary_delay::hold_next("store_results", "parental_check");
    step(app.press_key("up"));
    step(app.run_for(DELAY));
    step(app.wait_outside("Local C pending", WAIT, || first.is_entered()));
    send(app, "reauthorize", json!({"token": token, "allowed": true}));

    // Down starts at B. Up goes back from pending A to B within the switch delay.
    step(app.press_key("down"));
    step(app.press_key("up"));
    first.release();
    step(app.run_for(DELAY));
    ready_live_source(app, &source, Some(token), &channel);
    assert_eq!(iptv_app::player_opens(0), opens + 1);
    assert!(!app.screen().matches(PIN_PROMPT).unwrap());
    assert_live_plays(fixture, &["Local B"]);
}

#[test]
fn replacing_a_pending_pin_keeps_the_games_foreground_resume() {
    let Some(home) = sports_home!() else { return };
    replace_while_parked(home, PendingCheck::ChannelPin);
}

#[test]
fn replacing_a_pending_game_with_a_pin_keeps_the_foreground_resume() {
    let Some(home) = sports_home!() else { return };
    replace_while_parked(home, PendingCheck::OtherGame);
}

#[test]
fn canceling_a_pin_that_interrupted_the_games_own_verification_resumes_it() {
    let Some(home) = sports_home!() else { return };
    replace_while_parked(home, PendingCheck::Resume);
}

#[test]
fn add_to_multiview_is_hidden_while_a_main_tune_is_pending() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let mut fixture = launch(&server, home, true, &[]);
    let app = &mut fixture.app;
    let source = record_live_source(app);
    let before = iptv_app::player_opens(0);
    open_rail_item(app, "Sports hub");
    wait_text(app, "sports-focused-event", CURRENT_GAME);
    select(app);
    wait_open(app, before);
    let game = source.wait(app, "game playing on Local B", WAIT, |s| {
        s["url"] == server.url("/b.m3u8") && s["token"].is_u64()
    });
    let token = game["token"].as_u64().unwrap();
    let after_first = iptv_app::player_opens(0);

    // Hold a main Sports reopen so slot 0 is owned by a pending main request.
    let held = iptv_runtime::boundary_delay::hold_next("sports_verification", "revalidate");
    send(app, "reauthorize", json!({"token": token, "allowed": true}));
    step(app.wait_outside("main Sports verification held", WAIT, || held.is_entered()));
    step(app.long_press("id:sports-game >> text:Red Valley – Summit >> nth=0"));
    step(app.wait_for("id:menu-panel >> role:menuitem"));
    assert!(
        !app.screen()
            .matches("id:menu-panel >> role:menuitem[Add Local C live to multiview]")
            .unwrap()
    );
    held.release();
    wait_open(app, after_first);
    step(app.press_key("escape"));
    step(app.wait_for_gone("id:menu-panel >> role:menuitem", WAIT));

    step(app.long_press("id:sports-game >> text:Red Valley – Summit >> nth=0"));
    step(app.wait_for("id:menu-panel >> role:menuitem[Add Local C live to multiview]"));
}

#[test]
fn a_refused_blocked_guide_choice_resumes_a_parked_game() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let mut fixture = launch_prepared(
        home,
        &server,
        false,
        two_live_games(crate::support::now(), true),
        |path, source| {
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
            let local_c = iptv_providers::m3u::parse_m3u(&playlist)
                .channels
                .items
                .into_iter()
                .find(|ch| ch.name == "Local C")
                .unwrap();
            store
                .set_guide_block(
                    source,
                    iptv_core::organization::BlockKind::Channel,
                    local_c.id.as_str(),
                    true,
                )
                .unwrap();
        },
        |_| {},
    );
    let app: &mut Headless = &mut fixture.app;
    let source = record_live_source(app);
    let opens = watch_from_the_hub(app);
    wait_text(app, "player-banner-game", CURRENT_GAME);
    let game = source.wait(app, "game playing on Local B", WAIT, |s| {
        s["url"] == server.url("/b.m3u8") && s["token"].is_u64()
    });
    let token = game["token"].as_u64().unwrap();

    // Hold B's foreground reauthorization, then open the guide and select blocked Local C.
    let held = iptv_runtime::boundary_delay::hold_next("sports_verification", "revalidate");
    send(app, "reauthorize", json!({"token": token, "allowed": true}));
    step(app.wait_outside("Sports verification entered", WAIT, || held.is_entered()));
    step(app.press_key("escape"));
    step(app.wait_for("id:guide-ui >> label:Local C"));
    step(app.press("id:guide-ui >> label:Local C"));
    step(app.run_for(DELAY));
    held.release();

    // Refusing blocked Local C must release B's parked foreground resume.
    ready_live_source(app, &source, Some(token), &server.url("/b.m3u8"));
    assert_eq!(iptv_app::player_opens(0), opens + 1);
    assert_live_plays(fixture, &["Local B"]);
}

enum PendingCheck {
    ChannelPin,
    OtherGame,
    Resume,
}

fn replace_while_parked(home: crate::isolated::Home, check: PendingCheck) {
    let server = streams();
    let locked: &[&str] = if matches!(check, PendingCheck::ChannelPin) {
        &["Local A", "Local C"]
    } else {
        &["Local A"]
    };
    let mut fixture = launch(&server, home, true, locked);
    let app: &mut Headless = &mut fixture.app;
    let source = record_live_source(app);
    let opens = watch_from_the_hub(app);
    wait_text(app, "player-banner-game", CURRENT_GAME);
    let game = source.wait(app, "game playing on Local B", WAIT, |s| {
        s["url"] == server.url("/b.m3u8") && s["token"].is_u64()
    });
    let token = game["token"].as_u64().unwrap();

    // Interrupt C's admission, or the check for B's own foreground resume.
    let release: Box<dyn FnOnce()> = if matches!(check, PendingCheck::ChannelPin) {
        let first = iptv_runtime::boundary_delay::hold_next("store_results", "parental_check");
        step(app.press_key("up"));
        step(app.run_for(DELAY));
        step(app.wait_outside("Local C pending", WAIT, || first.is_entered()));
        send(app, "reauthorize", json!({"token": token, "allowed": true}));
        Box::new(move || first.release())
    } else if matches!(check, PendingCheck::OtherGame) {
        let game = "id:recent-strip >> label:/^Red Valley versus Summit,/";
        open_live_games(app);
        step(app.wait_for(game));
        let held = iptv_runtime::boundary_delay::hold_next("sports_verification", "revalidate");
        step(app.press(game));
        step(app.wait_for_gone("id:recent-strip", WAIT));
        step(app.wait_outside("Sports verification entered", WAIT, || held.is_entered()));
        send(app, "reauthorize", json!({"token": token, "allowed": true}));
        Box::new(move || held.release())
    } else {
        let held = iptv_runtime::boundary_delay::hold_next("sports_verification", "revalidate");
        send(app, "reauthorize", json!({"token": token, "allowed": true}));
        step(app.wait_outside("Sports verification entered", WAIT, || held.is_entered()));
        Box::new(move || held.release())
    };

    // B is still playing. Ch− selects A, whose PIN must outlive the stale reply.
    let second = iptv_runtime::boundary_delay::hold_next("store_results", "parental_check");
    step(app.press_key("down"));
    step(app.run_for(DELAY));
    step(app.wait_outside("Local A pending", WAIT, || second.is_entered()));
    release();
    second.release();
    step(app.wait_for(PIN_PROMPT));
    assert_eq!(iptv_app::player_opens(0), opens);
    step(app.press("id:parental-cancel"));
    step(app.wait_for_gone(PIN_PROMPT, WAIT));
    ready_live_source(app, &source, Some(token), &server.url("/b.m3u8"));
    assert_eq!(iptv_app::player_opens(0), opens + 1);
    assert_live_plays(fixture, &["Local B"]);
}

#[test]
fn back_restores_a_guide_channel_promoted_before_ready() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let mut fixture = launch_prepared(
        home,
        &server,
        true,
        iptv_app::generated_sports_guide(crate::support::now()),
        |_, _| {},
        |_| {},
    );
    let app: &mut Headless = &mut fixture.app;
    let source = record_live_source(app);
    let channel = server.url("/a.m3u8");
    let row = "id:guide-row >> label:Local A";
    step(app.press(row));
    step(app.run_for(DELAY));
    let preview = source.wait(app, "Local A published before Ready", WAIT, |s| {
        s["url"] == channel && s["token"].is_u64()
    });
    let token = preview["token"].as_u64().unwrap();
    let opens = iptv_app::player_opens(0);

    // Activating the same row promotes the loading preview without a new tune.
    step(app.press(row));
    assert_eq!(iptv_app::player_opens(0), opens);
    send(app, "state", json!({"state": "ready", "token": token}));
    step(app.wait_for("id:player-banner >> text:/Local A/"));
    leave_banner_for_guide(app);

    open_rail_item(app, "Sports hub");
    wait_text(app, "sports-focused-event", CURRENT_GAME);
    step(app.press_key("enter"));
    let watch_live = "id:sports-start-over >> role:button[Watch live]";
    step(app.wait_for(watch_live));
    step(app.press(watch_live));
    step(app.run_for(DELAY));
    let game = server.url("/b.m3u8");
    let published = source.wait(app, "Local B published before Ready", WAIT, |s| {
        s["url"] == game && s["token"].is_u64()
    });
    let canceled = published["token"].as_u64().unwrap();
    step(app.wait_for_gone("id:sports-screen", WAIT));

    // Back cancels the loading game and reopens the last channel that reached Ready.
    step(app.back());
    wait_text(app, "sports-focused-event", CURRENT_GAME);
    ready_live_source(app, &source, Some(canceled), &channel);
    assert_live_plays(fixture, &["Local A"]);
}

#[test]
fn opening_game_details_restores_a_connecting_channel_after_staged_selection() {
    let Some(home) = sports_home!() else { return };
    let server = streams();
    let mut fixture = launch(&server, home, true, &[]);
    let app: &mut Headless = &mut fixture.app;
    let source = record_live_source(app);
    let channel = server.url("/a.m3u8");
    step(app.press("id:guide-row >> label:Local A"));
    step(app.run_for(DELAY));
    let preview = source.wait(app, "Local A is connecting", WAIT, |s| {
        s["url"] == channel && s["token"].is_u64()
    });
    let token = preview["token"].as_u64().unwrap();
    let opens = iptv_app::player_opens(0);

    // Hold the competing source while A is still awaiting native Ready.
    open_rail_item(app, "Sports hub");
    wait_text(app, "sports-focused-event", CURRENT_GAME);
    let preparation = iptv_app::hold_source_preparation();
    let finished =
        iptv_app::watch_playback_continuation(0, iptv_app::PlaybackContinuation::LivePreparation);
    select(app);
    step(app.wait_outside("Local B is preparing", WAIT, || {
        preparation.wait_entered(Duration::ZERO)
    }));
    step(app.press_key("m"));
    wait_text(app, "menu-title", CURRENT_GAME);
    drop(preparation);
    step(
        app.wait_outside("the canceled preparation returned", WAIT, || {
            finished.load(Ordering::Acquire)
        }),
    );

    ready_live_source(app, &source, Some(token), &channel);
    assert_eq!(iptv_app::player_opens(0), opens + 1);
    assert_live_plays(fixture, &["Local A"]);
}
