//! The TV remote's watching journey (#87), driven by a remote's raw key
//! phases as Android reports them (`iptv_app::use_remote_key_phases`): a
//! key down, its auto-repeats and its release, with the app telling a tap
//! from a hold on its own clock.
//!
//! What it checks: either OK press opens the play bar once and the hold's
//! repeats and release do nothing more; rapid taps each act once; a press held while
//! the surface changes (a tap plays a channel) does nothing on release or
//! by timer; a held OK keeps the info card up and presses the card it was
//! held on. The journey: groups, choose a channel (full screen), the
//! controls, browse another channel without retuning, zap and the
//! previous channel, back to the guide and its mini-player, all on one
//! persistent `tv.player` with counted stream opens. At extra large text,
//! every play bar control the remote focuses stays whole on screen.
//!
//! Synthetic data only: the personalization fixture's three local channels.

use crate::AppHeadlessExt;
use crate::browse_fixture::bind_ok_to_info_card;
use crate::headless::KeyPhase;
use crate::personalization::{self, Fixture, step};
use crate::tv_shared_controls::{Lifetime, Players, persistent, record_players_into, selected};
use iptv_settings::{KeyBinding, PressKind, Settings, Value, keys};
use nsh_core::platform::{Idiom, Os};
use nsh_core::{NodeId, Size, prelude::px};
use nsh_tv::RemoteKey;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The app's log lines, printed and kept: what a dropped press leaves.
struct Lines(Mutex<Vec<String>>);

static LOG: Lines = Lines(Mutex::new(Vec::new()));

impl log::Log for Lines {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        metadata.level() <= log::Level::Info
    }

    fn log(&self, record: &log::Record) {
        if self.enabled(record.metadata()) {
            let line = record.args().to_string();
            eprintln!("[{}] {line}", record.target());
            self.0.lock().unwrap().push(line);
        }
    }

    fn flush(&self) {}
}

/// How many log lines so far contain `text`.
fn logged(text: &str) -> usize {
    LOG.0
        .lock()
        .unwrap()
        .iter()
        .filter(|l| l.contains(text))
        .count()
}

// TV scenarios feed the same explicit form-factor signal as the native host.
macro_rules! tv_isolated {
    () => {{
        fn here() {}
        crate::isolated::run_with_env(
            std::any::type_name_of_val(&here),
            &[("IPTV_TEST_DEVICE_SIGNALS", "1")],
        )
    }};
}

/// A TV on Android at 960×540 with remote phases and autoplay disabled.
fn tv(
    home: crate::isolated::Home,
    adjust: impl FnOnce(&mut Settings),
) -> (Fixture, Players, NodeId) {
    tv_with(home, adjust, |_, _| {})
}

/// [`tv`], with `prepare` changing the stored library before start.
fn tv_with(
    home: crate::isolated::Home,
    adjust: impl FnOnce(&mut Settings),
    prepare: impl FnOnce(&Path, iptv_store_sqlite::SourceId),
) -> (Fixture, Players, NodeId) {
    remote_with(home, Idiom::Tv, adjust, prepare)
}

/// [`tv_with`] on another `idiom` (a tablet with a remote, say).
fn remote_with(
    home: crate::isolated::Home,
    idiom: Idiom,
    adjust: impl FnOnce(&mut Settings),
    prepare: impl FnOnce(&Path, iptv_store_sqlite::SourceId),
) -> (Fixture, Players, NodeId) {
    iptv_app::use_remote_key_phases();
    log::set_logger(&LOG).expect("this process's only logger");
    log::set_max_level(log::LevelFilter::Info);
    let mut settings = Settings::new();
    settings.set("guide.autoplay", Value::Bool(false)).unwrap();
    settings.set("guide.switch_delay", Value::ms(250)).unwrap();
    settings
        .set("general.resume_last_channel", Value::Bool(false))
        .unwrap();
    settings
        .set("player.controls_panel_timeout", Value::secs(5))
        .unwrap();
    adjust(&mut settings);
    let lifetime = Players::default();
    let recorder = lifetime.clone();
    let mut fixture = personalization::launch_prepared(
        home,
        settings,
        prepare,
        |config| {
            config.environment.idiom = idiom;
            config.environment.os = Os::Android;
            config.viewport = Size::new(px(960.0), px(540.0));
        },
        move |app| record_players_into(app, recorder),
    );
    // The shell mounts the one player at start.
    let player = lifetime.first_player(&mut fixture.app);
    crate::device_signals::report(&mut fixture.app, "tv", false, true);
    // The remaining navigation opens groups; the remote's Right enters the
    // guide's channels, focus on Local A.
    step(fixture.app.open_guide_groups());
    step(fixture.app.remote_tap(RemoteKey::Right));
    (fixture, lifetime, player)
}

fn shows(app: &crate::Headless, selector: &str) -> bool {
    app.screen().matches(selector).unwrap()
}

#[test]
fn long_ok_on_a_group_reorders_it_in_the_guide() {
    let Some(home) = tv_isolated!() else { return };
    let (mut fixture, _, _) = tv(home, |_| {});
    let app = &mut fixture.app;
    hold(app, RemoteKey::Left, 700, true);
    step(app.press("id:guide-groups >> text:Sport"));
    hold(app, RemoteKey::Ok, 700, true);
    step(app.wait_for("id:menu-panel >> role:header[Sport]"));
    step(app.press("id:menu-panel >> text:Reorder group"));
    step(app.wait_for("id:organization-row-1 >> text:Sport"));
    step(app.remote_tap(RemoteKey::Ok));
    step(app.remote_tap(RemoteKey::Up));
    step(app.remote_tap(RemoteKey::Ok));
    step(app.wait_for("id:organization-row-0 >> text:Sport"));
    step(app.remote_tap(RemoteKey::Back));
    step(app.back());
    step(app.wait_for("text:Save order"));
    step(app.remote_tap(RemoteKey::Ok));
    step(app.wait_for_gone("id:organization-screen", Duration::from_secs(5)));
    let store = crate::isolated::open_database(&fixture.path).unwrap();
    assert_eq!(store.guide_groups(fixture.source).unwrap()[0].name, "Sport");
}

/// Whether the channel list over the video is open: one of its rows has
/// the focus pill (the layer stays mounted, unseen, while closed).
fn list_open(app: &crate::Headless) -> bool {
    let dark = nsh_core::Color((iptv_app::theme::FOCUSED_TEXT << 8) | 0xff);
    let screen = app.screen();
    screen
        .texts()
        .iter()
        .filter(|t| t.contains("  Local "))
        .any(|t| {
            screen
                .span_style(&format!("id:channel-list >> text:{t}"))
                .is_ok_and(|s| s.color == dark)
        })
}

/// Menu rows exist only while a context is open; the empty panel stays mounted.
fn menu_open(app: &crate::Headless) -> bool {
    shows(app, "id:menu-panel >> role:menuitem")
}

/// The last source the player was given, of those recorded.
fn source(recorded: &Lifetime) -> Option<&str> {
    recorded.sources.last().map(String::as_str)
}

/// The last source the player was given (waited for earlier) is still `url`.
#[track_caller]
fn still_plays(lifetime: &Players, url: &str) {
    lifetime.never(&format!("the player was given a source after {url}"), |l| {
        source(l) != Some(url)
    });
}

/// Waits until the player has been given `url`, then for its stream open.
#[track_caller]
fn plays(app: &mut crate::Headless, lifetime: &Players, url: &str, opens: u64) {
    if !lifetime.holds(app, |l| source(l) == Some(url)) || iptv_app::player_opens(0) < opens {
        step(app.run_for(Duration::from_millis(300)));
    }
    lifetime.wait(app, &format!("{url} opens"), Duration::from_secs(10), |l| {
        source(l) == Some(url) && iptv_app::player_opens(0) >= opens
    });
    assert_eq!(iptv_app::player_opens(0), opens, "{url}");
}

fn first_channel_fullscreen(app: &mut crate::Headless, lifetime: &Players) {
    step(app.remote_tap(RemoteKey::Ok));
    plays(app, lifetime, "http://example.test/a", 1);
    assert!(shows(app, "id:guide-preview"));
    step(app.remote_tap(RemoteKey::Ok));
    step(app.wait_for("id:player-banner >> text:/Local A/"));
}

/// A hold of `key` for `ms`: its down, an auto-repeat every 50 ms when
/// `repeats` (an Android remote; an IR remote sends none), its release.
fn hold(app: &mut crate::Headless, key: RemoteKey, ms: u64, repeats: bool) {
    hold_open(app, key, ms, repeats);
    step(app.remote_phase(key, KeyPhase::Up));
}

/// [`hold`] without its release: the key is still down.
fn hold_open(app: &mut crate::Headless, key: RemoteKey, ms: u64, repeats: bool) {
    step(app.remote_phase(key, KeyPhase::Down));
    let mut held = 0;
    while held < ms {
        step(app.run_for(Duration::from_millis(50)));
        held += 50;
        if repeats {
            step(app.remote_phase(key, KeyPhase::Repeat));
        }
    }
}

/// A hold decided by an auto-repeat: the first event is a repeat (focus
/// arrived mid-press, so no down armed a timer), the next comes past the
/// long-press threshold. The key stays down.
fn repeat_hold(app: &mut crate::Headless, key: RemoteKey) {
    step(app.remote_phase(key, KeyPhase::Repeat));
    step(app.run_for(Duration::from_millis(450)));
    step(app.remote_phase(key, KeyPhase::Repeat));
}

#[track_caller]
fn compact_menu_for(app: &mut crate::Headless, channel: &str, favorite: bool) {
    step(app.wait_for(&format!("id:menu-panel >> role:header[{channel}]")));
    step(app.wait_for(if favorite {
        "id:menu-panel >> text:Remove from favorites"
    } else {
        "id:menu-panel >> text:Add to favorites"
    }));
    assert!(shows(app, "id:menu-panel >> text:Channel options…"));
    assert!(!shows(app, "id:menu-panel >> text:Search"));
    assert!(!shows(app, "id:menu-panel >> text:Manage favorites…"));
}

#[track_caller]
fn pick_menu_item(app: &mut crate::Headless, label: &str) {
    let selector = format!("id:menu-panel >> role:menuitem[{label}]");
    step(app.wait_for(&selector));
    for _ in 0..40 {
        if app
            .screen()
            .accessibility_state(&selector)
            .unwrap()
            .selected
        {
            step(app.remote_tap(RemoteKey::Ok));
            return;
        }
        step(app.remote_tap(RemoteKey::Down));
    }
    panic!("the D-pad did not reach {label}");
}

#[test]
fn a_channel_can_be_renamed_and_restored_from_its_menu() {
    const EDITOR: &str = "id:organization-name-sheet";
    const FIELD: &str = "id:organization-name-sheet >> text:Local A";
    const EMPTY: &str = "id:organization-name-sheet >> text:Empty restores the provider name";
    const RESTORE: &str = "id:menu-panel >> role:menuitem[Restore channel name]";
    const WAIT: Duration = Duration::from_secs(5);
    let Some(home) = tv_isolated!() else { return };
    let (mut f, _, _) = tv(home, |_| {});
    let app = &mut f.app;

    step(app.remote_tap(RemoteKey::Menu));
    step(app.wait_for(RESTORE));
    assert!(app.screen().accessibility_state(RESTORE).unwrap().disabled);
    pick_menu_item(app, "Rename channel name");
    step(app.wait_for(FIELD));
    step(app.press("id:organization-name-sheet >> text:Done"));
    step(app.wait_for_gone(EDITOR, WAIT));
    step(app.remote_tap(RemoteKey::Menu));
    step(app.wait_for(RESTORE));
    assert!(app.screen().accessibility_state(RESTORE).unwrap().disabled);
    pick_menu_item(app, "Rename channel name");
    step(app.wait_for(FIELD));
    step(app.clear(FIELD));
    step(app.type_text(EMPTY, "  Generated Local  "));
    step(app.press("id:organization-name-sheet >> text:Done"));
    step(app.wait_for_gone(EDITOR, WAIT));
    step(app.wait_for("text:★ Generated Local"));

    step(app.remote_tap(RemoteKey::Menu));
    step(app.wait_for(RESTORE));
    assert!(!app.screen().accessibility_state(RESTORE).unwrap().disabled);
    pick_menu_item(app, "Restore channel name");
    step(app.wait_for("text:★ Local A"));
    step(app.remote_tap(RemoteKey::Menu));
    step(app.wait_for(RESTORE));
    assert!(app.screen().accessibility_state(RESTORE).unwrap().disabled);
}

#[test]
fn guide_context_gestures_share_channel_actions_without_tuning() {
    let Some(home) = tv_isolated!() else { return };
    let (mut fixture, lifetime, player) = tv(home, |_| {});
    let app = &mut fixture.app;
    // A short OK still tunes the preview. Browse B while A keeps playing:
    // the menu and its favorite action must target focus, not playback.
    step(app.remote_tap(RemoteKey::Ok));
    plays(app, &lifetime, "http://example.test/a", 1);
    step(app.remote_tap(RemoteKey::Down));
    for repeats in [false, true] {
        hold_open(app, RemoteKey::Ok, 700, repeats);
        compact_menu_for(app, "Local B", true);
        step(app.remote_phase(RemoteKey::Ok, KeyPhase::Up));
        assert!(menu_open(app), "the hold's release leaves its menu open");
        step(app.back());
        assert!(!menu_open(app));
    }
    step(app.remote_tap(RemoteKey::Menu));
    pick_menu_item(app, "More options");
    step(app.wait_for("id:menu-panel >> text:Manage favorites…"));
    assert!(shows(app, "id:menu-panel >> role:header[Local B]"));
    step(app.back());
    compact_menu_for(app, "Local B", true);
    assert!(
        app.screen()
            .accessibility_state("id:menu-panel >> role:menuitem[More options]")
            .unwrap()
            .selected,
        "Back restores the compact menu's focused entry"
    );
    step(app.remote_tap(RemoteKey::Ok));
    pick_menu_item(app, "Details");
    step(app.wait_for("id:description-layer >> text:/^Local B · /"));
    step(app.back());
    step(app.remote_tap(RemoteKey::Menu));
    pick_menu_item(app, "More options");
    pick_menu_item(app, "Manage favorites…");
    step(app.wait_for("id:favorites-editor >> text:/^Favorites · /"));
    assert!(
        !menu_open(app),
        "favorite management replaces the full menu"
    );
    step(app.back());
    step(app.remote_tap(RemoteKey::Menu));
    compact_menu_for(app, "Local B", true);
    step(app.remote_tap(RemoteKey::Ok));
    assert!(
        !menu_open(app),
        "the first compact action toggles the favorite"
    );
    hold(app, RemoteKey::Ok, 700, false);
    compact_menu_for(app, "Local B", false);
    step(app.back());
    step(app.remote_tap(RemoteKey::Up));
    step(app.remote_tap(RemoteKey::Menu));
    compact_menu_for(app, "Local A", true);
    step(app.back());
    assert_eq!(iptv_app::player_opens(0), 1, "context actions never retune");
    still_plays(&lifetime, "http://example.test/a");
    persistent(app, &lifetime, player);
}

#[test]
fn a_long_pause_override_toggles_while_short_pause_stays_idempotent() {
    let Some(home) = tv_isolated!() else { return };
    let (mut fixture, lifetime, _) = tv(home, |settings| {
        settings
            .set(
                keys::KEY_OVERRIDES.as_str(),
                Value::KeyBindings(vec![KeyBinding::new(
                    Some("player"),
                    "pause",
                    PressKind::Long,
                    "play_pause",
                )]),
            )
            .unwrap();
    });
    let app = &mut fixture.app;
    first_channel_fullscreen(app, &lifetime);
    let props = crate::vod_library::observe_props(app);
    step(app.remote_tap(RemoteKey::Pause));
    step(app.remote_tap(RemoteKey::Pause));
    assert_eq!(props.lock().unwrap()["paused"], true);
    hold(app, RemoteKey::Pause, 700, true);
    assert_eq!(props.lock().unwrap()["paused"], false);
}

#[test]
fn a_custom_long_ok_action_is_not_replaced_by_the_guide_context_menu() {
    let Some(home) = tv_isolated!() else { return };
    let (mut fixture, _, _) = tv(home, |settings| {
        settings
            .set(
                keys::KEY_OVERRIDES.as_str(),
                Value::KeyBindings(vec![
                    KeyBinding::new(Some("guide"), "ok", PressKind::Long, "toggle_favorite"),
                    KeyBinding::new(Some("guide"), "red", PressKind::Short, "show_menu"),
                ]),
            )
            .unwrap();
    });
    let app = &mut fixture.app;
    hold(app, RemoteKey::Ok, 700, true);
    assert!(
        !menu_open(app),
        "the custom action runs instead of ShowMenu"
    );
    hold(app, RemoteKey::Red, 700, true);
    compact_menu_for(app, "Local A", false);
    assert_eq!(iptv_app::player_opens(0), 0);
}

#[test]
fn player_list_menu_and_long_ok_share_the_focused_channel_actions() {
    let Some(home) = tv_isolated!() else { return };
    let (mut fixture, lifetime, player) = tv(home, |_| {});
    let app = &mut fixture.app;
    first_channel_fullscreen(app, &lifetime);
    step(app.remote_tap(RemoteKey::Left));
    step(app.remote_tap(RemoteKey::Down));
    for menu_key in [true, false] {
        if menu_key {
            hold(app, RemoteKey::Menu, 700, true);
        } else {
            hold(app, RemoteKey::Ok, 700, false);
        }
        compact_menu_for(app, "Local B", true);
        step(app.back());
        assert!(!menu_open(app), "Back closes the row's compact menu");
        assert!(list_open(app), "Back restores the focused player-list row");
        assert_eq!(
            app.screen()
                .span_style("id:channel-list >> role:row >> text:2  Local B")
                .unwrap()
                .color,
            nsh_core::Color((iptv_app::theme::FOCUSED_TEXT << 8) | 0xff),
            "the focused row is still B while A plays"
        );
    }
    assert_eq!(
        iptv_app::player_opens(0),
        1,
        "menus never tune the focused B"
    );
    still_plays(&lifetime, "http://example.test/a");
    persistent(app, &lifetime, player);
}

#[test]
fn timeline_pointer_context_is_compact_on_desktop_tablet_and_tv() {
    let Some(home) = tv_isolated!() else { return };
    let (mut fixture, _, _) = tv(home, |_| {});
    let app = &mut fixture.app;
    let cell = "id:guide-ui >> role:cell[No information] >> nth=1";
    for (device, idiom, os) in [
        ("desktop", Idiom::Desktop, Os::Linux),
        ("tablet", Idiom::Pad, Os::Android),
        ("tv", Idiom::Tv, Os::Android),
    ] {
        step(app.set_environment(device, |env| {
            env.idiom = idiom;
            env.os = os;
        }));
        crate::device_signals::report(app, device, true, true);
        step(app.long_press(cell));
        compact_menu_for(app, "Local A", true);
        step(app.back());
        if idiom == Idiom::Desktop {
            step(app.right_click(cell));
            compact_menu_for(app, "Local A", true);
            step(app.back());
        }
    }
    assert_eq!(iptv_app::player_opens(0), 0, "context gestures never tune");
}

#[test]
fn pointer_more_options_returns_key_focus_to_more_without_toggling_favorites() {
    let Some(home) = tv_isolated!() else { return };
    let (mut fixture, _, _) = tv(home, |_| {});
    let app = &mut fixture.app;
    let cell = "id:guide-ui >> role:cell[No information] >> nth=1";
    for touch in [true, false] {
        let device = if touch { "tablet" } else { "desktop" };
        step(app.set_environment(device, |env| {
            env.idiom = if touch { Idiom::Pad } else { Idiom::Desktop };
            env.os = if touch { Os::Android } else { Os::Linux };
        }));
        crate::device_signals::report(app, device, true, true);
        if touch {
            step(app.long_press(cell));
        } else {
            step(app.right_click(cell));
        }
        compact_menu_for(app, "Local A", true);
        // A pointer activates More without moving the D-pad's initial
        // favorite focus. Back must remember the action that was activated.
        step(app.press("id:menu-panel >> text:More options"));
        step(app.wait_for("id:menu-panel >> text:Manage favorites…"));
        assert!(shows(app, "id:menu-panel >> role:header[Local A]"));
        // Android delivers raw Back phases, then the platform Back callback.
        step(app.remote_tap(RemoteKey::Back));
        step(app.back());
        compact_menu_for(app, "Local A", true);
        assert!(
            app.screen()
                .accessibility_state("id:menu-panel >> role:menuitem[More options]")
                .unwrap()
                .selected,
            "Back after {device} More returns key focus to More"
        );
        step(app.remote_tap(RemoteKey::Ok));
        step(app.wait_for("id:menu-panel >> text:Manage favorites…"));
        assert!(shows(app, "id:menu-panel >> text:Remove from favorites"));
        step(app.remote_tap(RemoteKey::Menu));
        assert!(!menu_open(app));
    }
    assert_eq!(iptv_app::player_opens(0), 0, "menu inspection never tunes");
}

#[test]
fn favorite_actions_run_once_per_remote_hold_for_default_and_custom_keys() {
    let Some(home) = tv_isolated!() else { return };
    let (mut fixture, _, _) = tv(home, |settings| {
        settings
            .set(
                keys::KEY_OVERRIDES.as_str(),
                Value::KeyBindings(vec![
                    KeyBinding::new(Some("guide"), "green", PressKind::Short, "toggle_favorite"),
                    KeyBinding::new(Some("guide"), "ok", PressKind::Long, "toggle_favorite"),
                ]),
            )
            .unwrap();
    });
    let app = &mut fixture.app;
    for (key, favorite) in [(RemoteKey::Red, false), (RemoteKey::Green, true)] {
        step(app.remote_phase(key, KeyPhase::Down));
        step(app.run_for(Duration::from_millis(50)));
        step(app.remote_phase(key, KeyPhase::Repeat));
        step(app.remote_phase(key, KeyPhase::Up));
        step(app.remote_tap(RemoteKey::Menu));
        compact_menu_for(app, "Local A", favorite);
        step(app.back());
    }
    hold(app, RemoteKey::Ok, 700, true);
    step(app.remote_tap(RemoteKey::Menu));
    compact_menu_for(app, "Local A", false);
    assert_eq!(iptv_app::player_opens(0), 0);
}

/// PIN 2468 (generated, as `recordings_transport`) protecting Local C.
fn protect_local_c(path: &Path, source: iptv_store_sqlite::SourceId) {
    let mut store = crate::isolated::open_database(path).unwrap();
    store
        .set_parental_credential(&iptv_store_sqlite::parental::ParentalCredential {
            salt: [0x63; 16],
            verifier: [
                108, 253, 222, 238, 40, 38, 77, 8, 100, 135, 138, 42, 133, 48, 171, 236, 123, 169,
                134, 85, 199, 28, 212, 46, 152, 192, 13, 230, 58, 195, 156, 119,
            ],
            recovery_verifier: [0; 32],
            failures: 0,
            retry_after: 0,
        })
        .unwrap();
    let m = iptv_providers::m3u::parse_m3u(personalization::M3U);
    store
        .set_parental_blocked(
            &iptv_core::parental::Target::live(source.0, m.channels.items[2].id.as_str()),
            true,
        )
        .unwrap();
}

const PIN: &str = "id:parental-layer >> text:Enter parental PIN";

/// Back from full screen to the guide: the banner times out first (Back
/// would only hide it), then Back leaves full screen.
fn back_to_guide(app: &mut crate::Headless) {
    step(app.run_for(Duration::from_millis(3_500)));
    assert!(!shows(app, "id:player-banner"));
    step(app.back());
}

fn remap_guide_down_to_select(settings: &mut Settings) {
    settings
        .set(
            keys::KEY_OVERRIDES.as_str(),
            Value::KeyBindings(vec![KeyBinding::new(
                Some("guide"),
                "down",
                PressKind::Short,
                "select",
            )]),
        )
        .unwrap();
}

#[test]
fn a_remapped_select_only_activates_once_per_remote_press() {
    let Some(home) = tv_isolated!() else { return };
    let (mut fixture, lifetime, player) = tv(home, remap_guide_down_to_select);
    let app = &mut fixture.app;

    step(app.remote_phase(RemoteKey::Down, KeyPhase::Down));
    plays(app, &lifetime, "http://example.test/a", 1);
    step(app.remote_phase(RemoteKey::Down, KeyPhase::Repeat));
    step(app.remote_phase(RemoteKey::Down, KeyPhase::Up));
    assert!(shows(app, "id:guide-preview"));
    assert!(!shows(app, "id:player-banner"));

    step(app.remote_tap(RemoteKey::Down));
    step(app.wait_for("id:player-banner >> text:/Local A/"));
    assert_eq!(iptv_app::player_opens(0), 1);
    persistent(app, &lifetime, player);
}

/// A key bound to Program details over the video (#770) opens them and,
/// pressed again over them, closes them. Held, it opens them once: its
/// repeats are not read again in the details, where the same key means
/// something else (Record starts a recording there).
#[test]
fn a_key_bound_to_program_details_toggles_them_and_its_hold_does_nothing_else() {
    const DETAILS: &str = "id:description-scroll >> text:/\\S/";
    let Some(home) = tv_isolated!() else { return };
    let (mut fixture, lifetime, player) = tv(home, |settings| {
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
    });
    let app = &mut fixture.app;
    first_channel_fullscreen(app, &lifetime);
    let records = logged("action=Some(Record)");
    hold(app, RemoteKey::Record, 600, true);
    step(app.wait_for(DETAILS));
    assert_eq!(
        logged("action=Some(Record)"),
        records,
        "the held key's repeats acted in the details"
    );
    step(app.remote_tap(RemoteKey::Record));
    step(app.wait_for_gone(DETAILS, Duration::from_secs(2)));
    step(app.remote_tap(RemoteKey::Record));
    step(app.wait_for(DETAILS));
    step(app.remote_tap(RemoteKey::Record));
    step(app.wait_for_gone(DETAILS, Duration::from_secs(2)));
    assert_eq!(logged("action=Some(Record)"), records);
    persistent(app, &lifetime, player);

    // Details the guide opened keep Record's meaning there: it records,
    // and the details stay.
    back_to_guide(app);
    // OK on the next, upcoming program: its details over the guide.
    step(app.remote_tap(RemoteKey::Right));
    step(app.remote_tap(RemoteKey::Ok));
    step(app.wait_for(DETAILS));
    step(app.remote_tap(RemoteKey::Record));
    assert_eq!(logged("action=Some(Record)"), records + 1);
    assert!(shows(app, DETAILS), "Record closed the guide's details");
}

#[test]
fn a_desktop_favorite_remap_holds_repeats_and_restores_menu_navigation() {
    let Some(home) = tv_isolated!() else { return };
    let mut settings = Settings::new();
    settings.set("guide.autoplay", Value::Bool(false)).unwrap();
    settings
        .set(
            keys::KEY_OVERRIDES.as_str(),
            Value::KeyBindings(vec![
                KeyBinding::new(Some("guide"), "down", PressKind::Short, "toggle_favorite"),
                KeyBinding::new(Some("guide"), "up", PressKind::Short, "show_menu"),
            ]),
        )
        .unwrap();
    let keymap = Arc::new(Mutex::new(None));
    let observed = keymap.clone();
    let mut fixture = personalization::start_with_setup(home, settings, |app| {
        app.observe(move |_, batch| {
            for item in &batch.items {
                if let nsh_core::MountItem::Keymap(keys) = item {
                    *observed.lock().unwrap() = Some(keys.clone());
                }
            }
        });
    });
    let app = &mut fixture.app;
    let repeat = |app: &mut crate::Headless, key: &str| {
        let keys = keymap.lock().unwrap().clone().expect("mounted keymap");
        app.repeat_key_binding(key, &keys).unwrap()
    };

    step(app.press_key("down"));
    let repeated = repeat(app, "down");
    step(app.press_key("m"));
    compact_menu_for(app, "Local A", false);
    assert_eq!(repeated, nsh_core::keymap::KeyMatch::Held);

    // In the menu the same Down binding resolves to MoveDown and may
    // repeat; it must not retain the guide's one-shot policy.
    let favorite = "id:menu-panel >> role:menuitem[Add to favorites]";
    assert!(app.screen().accessibility_state(favorite).unwrap().selected);
    assert!(repeat(app, "down").fired().is_some());
    assert!(!app.screen().accessibility_state(favorite).unwrap().selected);
    step(app.press_key("m"));

    // A fresh press toggles exactly once. The custom menu shortcut is
    // also held in the guide, then becomes a navigation key in the menu.
    step(app.press_key("down"));
    assert_eq!(repeat(app, "up"), nsh_core::keymap::KeyMatch::Held);
    assert!(!menu_open(app));
    step(app.press_key("up"));
    compact_menu_for(app, "Local A", true);
    assert!(repeat(app, "up").fired().is_some());
    assert!(menu_open(app));
    step(app.press_key("m"));
    assert_eq!(iptv_app::keyboard_repeats("down"), Some(false));
    assert_eq!(iptv_app::keyboard_repeats("up"), Some(false));
    assert_eq!(iptv_app::player_opens(0), 0);
}

#[test]
fn a_desktop_key_remapped_to_select_repeats_only_outside_the_guide_grid() {
    let Some(home) = tv_isolated!() else { return };
    let mut settings = Settings::new();
    remap_guide_down_to_select(&mut settings);
    let mut fixture = personalization::start(home, settings);
    let app = &mut fixture.app;

    assert_eq!(iptv_app::keyboard_repeats("down"), Some(false));
    assert_eq!(iptv_app::keyboard_repeats("up"), Some(true));
    step(app.press_key("tab"));
    assert_eq!(iptv_app::keyboard_repeats("down"), Some(true));
    step(app.press_key("tab"));
    assert_eq!(iptv_app::keyboard_repeats("down"), Some(false));

    step(app.press_key("down"));
    step(app.run_until(
        "the remapped key starts preview playback",
        Duration::from_secs(5),
        |_| iptv_app::player_has_source(0),
    ));
    assert!(shows(app, "id:guide-preview"));
    step(app.press_key("down"));
    step(app.wait_for("id:player-banner >> text:/Local A/"));
    assert_eq!(iptv_app::keyboard_repeats("down"), Some(true));
    assert_eq!(iptv_app::player_opens(0), 1);
}

#[test]
fn long_ok_rapid_taps_and_a_surface_change_during_a_hold() {
    let Some(home) = tv_isolated!() else { return };
    let (mut fixture, lifetime, player) = tv(home, |_| {});
    let app = &mut fixture.app;

    first_channel_fullscreen(app, &lifetime);

    // Long OK, with an Android remote's repeats and then an IR remote's
    // single down and up: the recently watched strip opens once (#770),
    // on TV Guide while nothing else was watched; no info card, and
    // neither the repeats nor the release press TV Guide.
    for repeats in [true, false] {
        hold_open(app, RemoteKey::Ok, 700, repeats);
        // The hold opened the strip while the key was still down.
        assert!(shows(app, "id:recent-strip"), "repeats: {repeats}");
        assert!(selected(app, "recent-strip-guide"), "repeats: {repeats}");
        step(app.remote_phase(RemoteKey::Ok, KeyPhase::Up));
        assert!(selected(app, "recent-strip-guide"), "repeats: {repeats}");
        assert!(
            !shows(app, "id:player-card"),
            "no short OK after a long one"
        );
        assert_eq!(logged("recent strip: guide"), 0, "repeats: {repeats}");
        assert!(iptv_app::player_has_source(0));
        step(app.back());
        step(app.wait_for_gone("id:play-bar-layer", Duration::from_secs(2)));
    }
    // A repeat decides the hold before any timer: a press that focus
    // reached mid-hold (no down, so no timer) goes long on its repeat.
    repeat_hold(app, RemoteKey::Ok);
    assert!(shows(app, "id:recent-strip"), "decided by the repeat");
    assert!(selected(app, "recent-strip-guide"));
    assert_eq!(
        logged("key=ok phase=Repeat ctx=Player action=Some(ShowRecent)"),
        1
    );
    step(app.remote_phase(RemoteKey::Ok, KeyPhase::Up));
    step(app.back());
    step(app.wait_for_gone("id:play-bar-layer", Duration::from_secs(2)));
    assert_eq!(
        logged("play bar: Play or pause"),
        0,
        "no hold pressed Play/pause"
    );

    // The first tap opens the same bar. Each subsequent tap activates
    // its focused control once, without reopening or retuning the stream.
    step(app.remote_tap(RemoteKey::Ok));
    assert!(shows(app, "id:play-bar-layer"));
    assert!(selected(app, "play-bar-play-pause"));
    assert!(!shows(app, "id:player-card"));
    assert_eq!(logged("play bar: Play or pause"), 0);
    step(app.remote_tap(RemoteKey::Ok));
    assert_eq!(logged("play bar: Play or pause"), 1);
    step(app.remote_tap(RemoteKey::Ok));
    assert_eq!(logged("play bar: Play or pause"), 2);
    assert_eq!(iptv_app::player_opens(0), 1, "taps never retune");
    step(app.back());
    back_to_guide(app);

    // A press that started on the guide must not open the play bar after
    // a touch takes the video full screen.
    step(app.press("id:guide-ui >> label:Local B"));
    plays(app, &lifetime, "http://example.test/b", 2);
    step(app.remote_phase(RemoteKey::Ok, KeyPhase::Down));
    step(app.press("id:guide-ui >> label:Local B"));
    step(app.wait_for("id:player-banner"));
    step(app.run_for(Duration::from_millis(100)));
    step(app.remote_phase(RemoteKey::Ok, KeyPhase::Up));
    plays(app, &lifetime, "http://example.test/b", 2);
    assert!(
        !shows(app, "id:play-bar-layer"),
        "the early release does nothing"
    );
    assert_eq!(
        logged("ok Short dropped: the surface changed from Guide (Pane(Guide)) to Player (Video)"),
        1
    );
    back_to_guide(app);

    step(app.press("id:guide-ui >> label:Local C"));
    plays(app, &lifetime, "http://example.test/c", 3);
    step(app.remote_phase(RemoteKey::Ok, KeyPhase::Down));
    step(app.press("id:guide-ui >> label:Local C"));
    step(app.wait_for("id:player-banner"));
    step(app.run_for(Duration::from_millis(450)));
    step(app.remote_phase(RemoteKey::Ok, KeyPhase::Repeat));
    step(app.remote_phase(RemoteKey::Ok, KeyPhase::Up));
    plays(app, &lifetime, "http://example.test/c", 3);
    assert!(!menu_open(app), "no menu by the timer");
    assert!(!shows(app, "id:play-bar-layer"), "no controls by a repeat");
    assert!(!shows(app, "id:player-card"), "no card by the release");
    assert_eq!(
        logged("ok Long dropped: the surface changed from Guide (Pane(Guide)) to Player (Video)"),
        1
    );
    persistent(app, &lifetime, player);
}

#[test]
fn the_remote_journey_browses_without_retuning_and_returns_to_the_guide() {
    let Some(home) = tv_isolated!() else { return };
    let (mut fixture, lifetime, player) = tv(home, |_| {});
    let app = &mut fixture.app;

    // Groups: hold Left in the guide; Right returns to the channels.
    hold(app, RemoteKey::Left, 600, true);
    step(app.wait_for("id:guide-groups >> text:Favorites"));
    hold(app, RemoteKey::Ok, 600, false);
    step(app.wait_for("id:menu-panel >> text:/^Channel order:/"));
    assert!(!shows(app, "id:menu-panel >> text:Rename group name"));
    step(app.back());
    step(app.wait_for_gone(
        "id:menu-panel >> text:/^Channel order:/",
        Duration::from_secs(2),
    ));
    assert!(shows(app, "id:guide-groups >> text:Favorites"));
    step(app.remote_tap(RemoteKey::Down));
    hold(app, RemoteKey::Ok, 600, true);
    step(app.wait_for("id:menu-panel >> role:header[News]"));
    assert!(shows(app, "id:menu-panel >> text:Rename group name"));
    step(app.back());
    step(app.wait_for_gone(
        "id:menu-panel >> text:Rename group name",
        Duration::from_secs(2),
    ));
    step(app.remote_tap(RemoteKey::Up));
    step(app.remote_tap(RemoteKey::Right));
    assert_eq!(iptv_app::player_opens(0), 0, "browsing never plays");

    // Choose Local A: full screen. The controls, then Back.
    first_channel_fullscreen(app, &lifetime);
    step(app.remote_tap(RemoteKey::Menu));
    step(app.wait_for("id:play-bar-layer"));
    assert!(selected(app, "play-bar-play-pause"));
    step(app.back());
    step(app.wait_for_gone("id:play-bar-layer", Duration::from_secs(2)));

    // Browse another channel in the list over the video: focus moves to
    // Local B, nothing retunes (autoplay is off); Back closes the list.
    step(app.remote_tap(RemoteKey::Left));
    assert!(list_open(app), "the list over the video");
    step(app.remote_tap(RemoteKey::Down));
    hold(app, RemoteKey::Ok, 600, true);
    step(app.wait_for("id:menu-panel >> role:header[Local B]"));
    step(app.wait_for("id:menu-panel >> text:Channel options…"));
    assert!(!shows(app, "id:menu-panel >> text:Manage favorites…"));
    step(app.back());
    assert!(list_open(app), "Back closes only the channel menu");
    let row = "id:channel-list >> role:row >> text:2  Local B";
    let selected_text = app.screen().span_style(row).unwrap().color;
    assert_eq!(
        selected_text,
        nsh_core::Color((iptv_app::theme::FOCUSED_TEXT << 8) | 0xff),
        "Back leaves the same channel focused",
    );
    hold(app, RemoteKey::Ok, 600, true);
    step(app.wait_for("id:menu-panel >> text:Remove from favorites"));
    step(app.remote_tap(RemoteKey::Ok));
    step(app.wait_for_gone(
        "id:menu-panel >> text:Remove from favorites",
        Duration::from_secs(2),
    ));
    hold(app, RemoteKey::Ok, 600, false);
    step(app.wait_for("id:menu-panel >> text:Add to favorites"));
    step(app.back());
    // A touch that changes columns while OK is down cannot retarget its
    // pending channel gesture to the group underneath.
    step(app.remote_phase(RemoteKey::Ok, KeyPhase::Down));
    step(app.press("id:channel-list >> text:/^◂/"));
    step(app.wait_for("id:channel-list-groups >> text:News"));
    step(app.run_for(Duration::from_millis(600)));
    step(app.remote_phase(RemoteKey::Ok, KeyPhase::Up));
    assert!(!shows(app, "id:menu-panel >> text:/^Channel order:/"));
    assert!(!shows(app, "id:menu-panel >> text:Channel options…"));
    step(app.back());
    step(app.run_for(Duration::from_secs(3)));
    assert_eq!(
        iptv_app::player_opens(0),
        1,
        "browsing the list never tunes"
    );
    still_plays(&lifetime, "http://example.test/a");
    step(app.back());
    assert!(!list_open(app), "Back closes the list");

    // Zap up to Local B, then the previous channel (Right) is Local A.
    step(app.remote_tap(RemoteKey::Up));
    plays(app, &lifetime, "http://example.test/b", 2);
    step(app.remote_tap(RemoteKey::Right));
    plays(app, &lifetime, "http://example.test/a", 3);
    step(app.remote_tap(RemoteKey::Previous));
    plays(app, &lifetime, "http://example.test/b", 4);

    // Back returns to the guide; browsing there does not tune either.
    back_to_guide(app);
    for key in [RemoteKey::Down, RemoteKey::Up, RemoteKey::Up] {
        step(app.remote_tap(key));
    }
    step(app.run_for(Duration::from_secs(2)));
    assert_eq!(
        iptv_app::player_opens(0),
        4,
        "browsing the guide never tunes"
    );
    // Up from the rail's Search item reaches the mini-player; OK returns
    // the playing channel to full screen as it is.
    hold(app, RemoteKey::Left, 600, true);
    step(app.remote_tap(RemoteKey::Left));
    step(app.remote_tap(RemoteKey::Up));
    assert!(selected(app, "guide-preview"));
    step(app.remote_tap(RemoteKey::Ok));
    step(app.wait_for("id:player-banner >> text:/Local B/"));
    assert_eq!(
        iptv_app::player_opens(0),
        4,
        "the mini-player never reopens"
    );
    back_to_guide(app);
    still_plays(&lifetime, "http://example.test/b");
    persistent(app, &lifetime, player);
}

/// The play bar's control ids, in their order on the bar.
const BAR: [&str; 14] = [
    "play-bar-mute",
    "play-bar-channels",
    "play-bar-guide",
    "play-bar-rewind",
    "play-bar-play-pause",
    "play-bar-forward",
    "play-bar-favorite",
    "play-bar-pip",
    "play-bar-multiview",
    "play-bar-record",
    "play-bar-picture",
    "play-bar-tracks",
    "play-bar-details",
    "play-bar-more",
];

#[test]
fn extra_large_text_keeps_every_focused_bar_control_on_screen() {
    let Some(home) = tv_isolated!() else { return };
    let (mut fixture, lifetime, player) = tv(home, |settings| {
        settings
            .set("appearance.font_size", Value::Enum("extra_large".into()))
            .unwrap();
    });
    let app = &mut fixture.app;
    first_channel_fullscreen(app, &lifetime);
    step(app.remote_tap(RemoteKey::Menu));
    step(app.wait_for("id:play-bar-layer"));
    // Left to the first enabled control, then Right through all of them:
    // exactly one shows focus at a time, whole and inside the screen.
    for _ in 0..BAR.len() {
        step(app.remote_tap(RemoteKey::Left));
    }
    let mut visited = Vec::new();
    for _ in 0..BAR.len() {
        let focused: Vec<_> = BAR.iter().filter(|id| selected(app, id)).collect();
        assert_eq!(focused.len(), 1, "one focused control: {focused:?}");
        let id = *focused[0];
        let nodes = app.screen().layout_nodes();
        let bounds = nodes
            .iter()
            .find(|n| n.test_id.as_deref() == Some(id))
            .unwrap()
            .bounds;
        assert!(
            bounds.size.width.0 > 0.0
                && bounds.size.height.0 > 0.0
                && bounds.origin.x.0 >= -1.0
                && bounds.origin.y.0 >= -1.0
                && bounds.origin.x.0 + bounds.size.width.0 <= 961.0
                && bounds.origin.y.0 + bounds.size.height.0 <= 541.0,
            "{id} is whole on screen at extra large text: {bounds:?}"
        );
        if !visited.contains(&id) {
            visited.push(id);
        }
        step(app.remote_tap(RemoteKey::Right));
    }
    assert!(
        visited.len() >= 6,
        "the remote reaches the bar's live controls: {visited:?}"
    );
    assert!(!visited.contains(&"play-bar-rewind"), "live skips rewind");
    assert!(
        !app.screen()
            .matches("id:play-bar-previous-channel")
            .unwrap()
            && !app.screen().matches("id:play-bar-next-channel").unwrap(),
        "TV omits pointer channel transport buttons"
    );
    assert_eq!(iptv_app::player_opens(0), 1);
    persistent(app, &lifetime, player);
}

/// Watched before, newest last: Local C, then Local B.
fn watched_c_then_b(path: &Path, source: iptv_store_sqlite::SourceId) {
    let catalog = iptv_providers::m3u::parse_m3u(personalization::M3U);
    let mut store = crate::isolated::open_database(path).unwrap();
    for (name, at) in [("Local C", 1), ("Local B", 2)] {
        let channel = catalog
            .channels
            .items
            .iter()
            .find(|channel| channel.name == name)
            .unwrap();
        store
            .record_watch(
                source,
                &channel.id,
                iptv_providers::model::ContentKind::Live,
                at,
                None,
            )
            .unwrap();
    }
}

/// Over full-screen live video OK opens the play bar, with no channels in
/// it, and Long OK the recently watched strip (#770): TV Guide, the live
/// channels watched before (newest first, the one playing left out), then
/// Clear. Left and Right move along it and stop at its ends; OK on a
/// channel tunes it on the same player and closes the strip; on TV Guide,
/// the guide over the video; on Clear, the list empties and the strip
/// keeps TV Guide and Clear. Back closes it, and it hides on its own.
#[test]
fn long_ok_opens_the_recently_watched_strip_over_live_video() {
    const STRIP: &str = "id:recent-strip";
    const CHANNEL: &str = "id:recent-strip-channel";
    const GUIDE: &str = "recent-strip-guide";
    const CLEAR: &str = "recent-strip-clear";
    let channel = |name: &str| format!("id:recent-strip >> label:/{name}$/");
    let focused = |app: &crate::Headless, name: &str| {
        app.screen()
            .accessibility_state(&channel(name))
            .is_ok_and(|state| state.selected)
    };
    let Some(home) = tv_isolated!() else { return };
    let (mut fixture, lifetime, player) = tv_with(home, |_| {}, watched_c_then_b);
    let app = &mut fixture.app;
    first_channel_fullscreen(app, &lifetime);

    // A tap: the play bar on Play/pause, without the strip's channels.
    step(app.remote_tap(RemoteKey::Ok));
    assert!(shows(app, "id:play-bar-layer"));
    assert!(selected(app, "play-bar-play-pause"));
    assert!(!shows(app, STRIP));
    assert_eq!(app.screen().count(CHANNEL).unwrap(), 0);
    close_play_bar(app);

    // A hold: the strip, on the channel watched before this one.
    hold(app, RemoteKey::Ok, 700, true);
    assert!(shows(app, STRIP));
    assert!(focused(app, "Local B"), "the previous channel first");
    assert!(shows(app, &format!("id:{GUIDE}")) && shows(app, &format!("id:{CLEAR}")));
    assert_eq!(app.screen().count(CHANNEL).unwrap(), 2);
    // Channel numbers show (the default): before each name for screen
    // readers; a channel without a logo shows its number in the logo's
    // place either way.
    assert!(shows(app, "id:recent-strip >> label:/^\\d+  Local B$/"));
    assert_eq!(
        app.screen()
            .count("id:recent-strip >> text:/^\\d+$/")
            .unwrap(),
        2
    );
    assert!(!shows(app, &channel("Local A")), "A is on screen");
    assert!(
        !shows(app, "id:play-bar-play-pause"),
        "no play bar under it"
    );
    // TV Guide first, Clear last; the ends hold; moving plays nothing.
    step(app.remote_tap(RemoteKey::Left));
    assert!(selected(app, GUIDE));
    step(app.remote_tap(RemoteKey::Left));
    assert!(selected(app, GUIDE), "stops at TV Guide");
    for _ in 0..4 {
        step(app.remote_tap(RemoteKey::Right));
    }
    assert!(selected(app, CLEAR), "stops at Clear");
    step(app.remote_tap(RemoteKey::Left));
    assert!(focused(app, "Local C"));
    assert_eq!(iptv_app::player_opens(0), 1, "moving plays nothing");
    // OK on C: C plays on the same player, the strip closed.
    step(app.remote_tap(RemoteKey::Ok));
    step(app.wait_for_gone(STRIP, Duration::from_secs(2)));
    plays(app, &lifetime, "http://example.test/c", 2);
    persistent(app, &lifetime, player);

    // A, just left, comes first now; Back closes the strip.
    hold(app, RemoteKey::Ok, 700, false);
    assert!(focused(app, "Local A"));
    step(app.remote_tap(RemoteKey::Right));
    assert!(focused(app, "Local B"));
    step(app.back());
    step(app.wait_for_gone("id:play-bar-layer", Duration::from_secs(2)));
    // It hides on its own, as the play bar does.
    hold(app, RemoteKey::Ok, 700, true);
    assert!(shows(app, STRIP));
    step(app.run_for(Duration::from_secs(10)));
    step(app.wait_for_gone(STRIP, Duration::from_secs(2)));

    // TV Guide: the guide over the video, which plays on.
    hold(app, RemoteKey::Ok, 700, true);
    step(app.remote_tap(RemoteKey::Left));
    step(app.remote_tap(RemoteKey::Ok));
    step(app.wait_for_gone(STRIP, Duration::from_secs(2)));
    assert_eq!(logged("recent strip: guide"), 1);
    step(app.wait_for("id:guide-ui >> label:Local B"));
    assert_eq!(iptv_app::player_opens(0), 2);
    persistent(app, &lifetime, player);
    // OK on the playing channel: full screen again, as it plays.
    step(app.remote_tap(RemoteKey::Ok));
    step(app.wait_for("id:player-banner >> text:/Local C/"));
    assert_eq!(iptv_app::player_opens(0), 2);

    // Right held lists the same history the strip shows.
    hold(app, RemoteKey::Right, 700, true);
    step(app.wait_for("text:Recently watched"));
    step(app.back());
    step(app.wait_for_gone("text:Recently watched", Duration::from_secs(2)));

    // Clear: the list empties; TV Guide and a Clear with nothing to clear
    // stay, focus on TV Guide.
    hold(app, RemoteKey::Ok, 700, true);
    assert_eq!(app.screen().count(CHANNEL).unwrap(), 2);
    for _ in 0..3 {
        step(app.remote_tap(RemoteKey::Right));
    }
    assert!(selected(app, CLEAR));
    step(app.remote_tap(RemoteKey::Ok));
    step(app.wait_for_gone(CHANNEL, Duration::from_secs(2)));
    assert!(shows(app, STRIP), "Clear leaves the strip open");
    assert!(selected(app, GUIDE));
    step(app.remote_tap(RemoteKey::Right));
    assert!(selected(app, GUIDE), "nothing to clear: Clear is passed by");
    assert_eq!(logged("recent strip: clear"), 1);
    step(app.back());
    step(app.wait_for_gone("id:play-bar-layer", Duration::from_secs(2)));
    // Right held finds that history empty too: no list opens.
    hold(app, RemoteKey::Right, 700, true);
    assert_eq!(logged("long press by timer: ShowHistory"), 2);
    assert!(!shows(app, "text:Recently watched"));
    // This session's previous channel stays: Right goes back to A.
    let opens = iptv_app::player_opens(0);
    step(app.remote_tap(RemoteKey::Right));
    plays(app, &lifetime, "http://example.test/a", opens + 1);
    // Ch+ under the strip changes channel; the strip stays.
    hold(app, RemoteKey::Ok, 700, true);
    let opens = iptv_app::player_opens(0);
    step(app.remote_tap(RemoteKey::ChannelUp));
    step(app.run_for(Duration::from_millis(300)));
    step(
        app.wait_outside("the next channel opens", Duration::from_secs(5), || {
            iptv_app::player_opens(0) > opens
        }),
    );
    assert!(shows(app, STRIP));
    persistent(app, &lifetime, player);
}

/// The strip's names follow **Channel numbers**
/// (`guide.show_channel_numbers`): with numbers on, a tile's name for
/// screen readers starts with its number; off, the name alone. A channel
/// without a logo shows its number in the logo's place either way, never a
/// blank block (#770, #777).
#[test]
fn the_recently_watched_strip_follows_channel_numbers() {
    const NUMBERED: &str = "id:recent-strip >> label:/^\\d+  /";
    const DIGITS: &str = "id:recent-strip >> text:/^\\d+$/";
    let Some(home) = tv_isolated!() else { return };
    let (mut fixture, lifetime, _) = tv_with(
        home,
        |s| {
            s.set("guide.show_channel_numbers", Value::Bool(false))
                .unwrap();
        },
        watched_c_then_b,
    );
    let app = &mut fixture.app;
    first_channel_fullscreen(app, &lifetime);
    hold(app, RemoteKey::Ok, 700, true);
    step(app.wait_for("id:recent-strip >> label:/^Local B$/"));
    assert_eq!(app.screen().count("id:recent-strip-channel").unwrap(), 2);
    assert_eq!(app.screen().count(NUMBERED).unwrap(), 0, "no numbered name");
    assert_eq!(
        app.screen().count(DIGITS).unwrap(),
        2,
        "a number in place of each missing logo"
    );
}

/// The strip's Clear is behind the parental PIN when the PIN guards
/// settings, as Settings' Clear watch history is: cancelled, the list
/// stays; with the PIN, it empties (#770).
#[test]
fn the_strips_clear_asks_for_the_settings_pin() {
    use iptv_store_sqlite::parental::ParentalCredential;
    const CHANNEL: &str = "id:recent-strip-channel";
    let Some(home) = tv_isolated!() else { return };
    let (mut fixture, lifetime, _) = tv_with(
        home,
        |s| {
            s.set(
                "parental.require_pin_for",
                Value::choice("blocked_content_and_settings"),
            )
            .unwrap();
        },
        |path, source| {
            watched_c_then_b(path, source);
            // The PIN 2468 (`parental::aggregate_playlist_reorder_requires_the_settings_pin`).
            crate::isolated::open_database(path)
                .unwrap()
                .set_parental_credential(&ParentalCredential {
                    salt: [0x63; 16],
                    verifier: [
                        108, 253, 222, 238, 40, 38, 77, 8, 100, 135, 138, 42, 133, 48, 171, 236,
                        123, 169, 134, 85, 199, 28, 212, 46, 152, 192, 13, 230, 58, 195, 156, 119,
                    ],
                    recovery_verifier: [0; 32],
                    failures: 0,
                    retry_after: 0,
                })
                .unwrap();
        },
    );
    let app = &mut fixture.app;
    first_channel_fullscreen(app, &lifetime);
    let clear = |app: &mut crate::Headless| {
        hold(app, RemoteKey::Ok, 700, true);
        assert_eq!(app.screen().count(CHANNEL).unwrap(), 2);
        for _ in 0..3 {
            step(app.remote_tap(RemoteKey::Right));
        }
        assert!(selected(app, "recent-strip-clear"));
        step(app.remote_tap(RemoteKey::Ok));
        step(app.wait_for_within(PIN, Duration::from_secs(5)));
    };
    let closed = |app: &mut crate::Headless| {
        step(app.run_for(Duration::from_millis(500)));
        step(app.wait_for_gone(PIN, Duration::from_secs(20)));
        if shows(app, "id:recent-strip") {
            step(app.back());
            step(app.wait_for_gone("id:recent-strip", Duration::from_secs(2)));
        }
    };
    clear(app);
    assert_eq!(logged("recent strip: clear"), 1);
    // Back cancels the PIN.
    step(app.back());
    closed(app);
    // Cancelled, nothing was cleared: the strip lists both again.
    clear(app);
    for digit in [2, 4, 6, 8] {
        step(app.remote_tap(RemoteKey::Digit(digit)));
    }
    step(app.remote_tap(RemoteKey::Ok));
    closed(app);
    hold(app, RemoteKey::Ok, 700, true);
    assert!(shows(app, "id:recent-strip"));
    assert_eq!(
        app.screen().count(CHANNEL).unwrap(),
        0,
        "cleared with the PIN"
    );
}

#[test]
fn a_tv_controls_override_opens_the_recent_strip_without_zapping() {
    let Some(home) = tv_isolated!() else { return };
    let (mut fixture, lifetime, player) = tv_with(
        home,
        |settings| {
            settings
                .set(
                    keys::KEY_OVERRIDES.as_str(),
                    Value::KeyBindings(vec![KeyBinding::new(
                        Some("controls"),
                        "channel_up",
                        PressKind::Short,
                        "show_recent",
                    )]),
                )
                .unwrap();
        },
        watched_c_then_b,
    );
    let app = &mut fixture.app;
    first_channel_fullscreen(app, &lifetime);
    step(app.remote_tap(RemoteKey::Ok));
    step(app.wait_for("id:play-bar-play-pause"));

    step(app.remote_tap(RemoteKey::ChannelUp));
    step(app.wait_for("id:recent-strip >> label:/Local B$/"));
    still_plays(&lifetime, "http://example.test/a");
    assert_eq!(iptv_app::player_opens(0), 1);
    persistent(app, &lifetime, player);
}

/// "Recently watched strip" bound to a key on a device that is not a TV
/// (a binding made on a TV) does nothing there: the key keeps its own
/// meaning, Ch+ zaps, and no strip opens (#770).
#[test]
fn the_strip_action_leaves_a_key_its_own_meaning_off_a_tv() {
    let Some(home) = tv_isolated!() else { return };
    let (mut fixture, lifetime, _) = remote_with(
        home,
        Idiom::Pad,
        |s| {
            s.set(
                keys::KEY_OVERRIDES.as_str(),
                Value::KeyBindings(vec![KeyBinding::new(
                    Some("player"),
                    "channel_up",
                    PressKind::Short,
                    "show_recent",
                )]),
            )
            .unwrap();
        },
        watched_c_then_b,
    );
    let app = &mut fixture.app;
    first_channel_fullscreen(app, &lifetime);
    step(app.remote_tap(RemoteKey::ChannelUp));
    step(app.run_for(Duration::from_millis(300)));
    step(app.wait_outside("Ch+ zaps", Duration::from_secs(5), || {
        iptv_app::player_opens(0) > 1
    }));
    assert!(!shows(app, "id:recent-strip"), "no strip off a TV");
    assert_eq!(logged("recent strip: open"), 0);
    assert_eq!(logged("action=Some(ShowRecent)"), 0);
}

/// Info over full-screen video shows the info card alone; again, or over
/// the play bar, the program's details, as the bar's Program details
/// button; again, it closes them (#770).
#[test]
fn info_again_opens_the_programs_details_and_closes_them() {
    // The layer stays mounted; its card has text only while it shows.
    const DETAILS: &str = "id:description-scroll >> text:/\\S/";
    let Some(home) = tv_isolated!() else { return };
    let (mut fixture, lifetime, player) = tv(home, |_| {});
    let app = &mut fixture.app;
    first_channel_fullscreen(app, &lifetime);
    // Over the bar: the details, then Info closes them.
    step(app.remote_tap(RemoteKey::Ok));
    assert!(selected(app, "play-bar-play-pause"));
    step(app.remote_tap(RemoteKey::Info));
    step(app.wait_for(DETAILS));
    step(app.remote_tap(RemoteKey::Info));
    step(app.wait_for_gone(DETAILS, Duration::from_secs(2)));
    close_play_bar(app);
    // Info first shows the info card alone, as before; again, the details.
    step(app.remote_tap(RemoteKey::Info));
    step(app.wait_for("id:player-card"));
    assert!(!shows(app, DETAILS));
    step(app.remote_tap(RemoteKey::Info));
    step(app.wait_for(DETAILS));
    step(app.back());
    step(app.wait_for_gone(DETAILS, Duration::from_secs(2)));
    assert_eq!(iptv_app::player_opens(0), 1);
    persistent(app, &lifetime, player);
}

/// A hold bound to Program details over the video (#770) closes them as it
/// opened them: in the details its press waits to tell a tap from a hold
/// too, so neither the hold nor its tap's own action (Record records
/// there) runs at once.
#[test]
fn a_held_program_details_key_closes_them_without_acting_in_them() {
    const DETAILS: &str = "id:description-scroll >> text:/\\S/";
    let Some(home) = tv_isolated!() else { return };
    let (mut fixture, lifetime, player) = tv(home, |settings| {
        settings
            .set(
                keys::KEY_OVERRIDES.as_str(),
                Value::KeyBindings(vec![KeyBinding::new(
                    Some("player"),
                    "record",
                    PressKind::Long,
                    "show_details",
                )]),
            )
            .unwrap();
    });
    let app = &mut fixture.app;
    first_channel_fullscreen(app, &lifetime);
    let records = logged("action=Some(Record)");
    hold(app, RemoteKey::Record, 700, true);
    step(app.wait_for(DETAILS));
    hold(app, RemoteKey::Record, 700, true);
    step(app.wait_for_gone(DETAILS, Duration::from_secs(2)));
    step(app.run_for(Duration::from_millis(300)));
    assert!(!shows(app, DETAILS), "the hold's repeats opened them again");
    assert_eq!(
        logged("action=Some(Record)"),
        records,
        "the hold recorded in the details"
    );
    persistent(app, &lifetime, player);
}

/// A key bound to the strip or to Program details is theirs until it goes
/// up once it opened or closed them: held, its repeats do not act in what
/// now has the keys (Ch+ would zap under the strip).
#[test]
fn a_held_strip_or_details_key_does_nothing_more_until_released() {
    const DETAILS: &str = "id:description-scroll >> text:/\\S/";
    let Some(home) = tv_isolated!() else { return };
    let (mut fixture, lifetime, player) = tv_with(
        home,
        |settings| {
            settings
                .set(
                    keys::KEY_OVERRIDES.as_str(),
                    Value::KeyBindings(vec![
                        KeyBinding::new(
                            Some("player"),
                            "channel_up",
                            PressKind::Short,
                            "show_recent",
                        ),
                        KeyBinding::new(Some("player"), "record", PressKind::Short, "show_details"),
                    ]),
                )
                .unwrap();
        },
        watched_c_then_b,
    );
    let app = &mut fixture.app;
    first_channel_fullscreen(app, &lifetime);
    let zaps = logged("action=Some(ChannelUp)");
    hold(app, RemoteKey::ChannelUp, 700, true);
    step(app.run_for(Duration::from_millis(500)));
    assert!(shows(app, "id:recent-strip"));
    assert_eq!(
        logged("action=Some(ChannelUp)"),
        zaps,
        "the held key's repeats zapped under the strip"
    );
    assert_eq!(iptv_app::player_opens(0), 1);
    step(app.back());
    step(app.wait_for_gone("id:play-bar-layer", Duration::from_secs(2)));

    let records = logged("action=Some(Record)");
    step(app.remote_tap(RemoteKey::Record));
    step(app.wait_for(DETAILS));
    hold(app, RemoteKey::Record, 700, true);
    step(app.wait_for_gone(DETAILS, Duration::from_secs(2)));
    step(app.run_for(Duration::from_millis(300)));
    assert!(!shows(app, DETAILS), "the hold opened them again");
    assert_eq!(logged("action=Some(Record)"), records);
    persistent(app, &lifetime, player);
}

#[test]
fn held_info_closing_details_does_not_zap() {
    const DETAILS: &str = "id:description-scroll >> text:/\\S/";
    let Some(home) = tv_isolated!() else { return };
    let (mut fixture, lifetime, _) = tv(home, |settings| {
        settings
            .set(
                keys::KEY_OVERRIDES.as_str(),
                Value::KeyBindings(vec![
                    KeyBinding::new(Some("player"), "info", PressKind::Short, "channel_up"),
                    KeyBinding::new(Some("player"), "record", PressKind::Short, "show_details"),
                ]),
            )
            .unwrap();
    });
    let app = &mut fixture.app;
    first_channel_fullscreen(app, &lifetime);
    step(app.remote_tap(RemoteKey::Record));
    step(app.wait_for(DETAILS));
    let zaps = logged("action=Some(ChannelUp)");
    hold(app, RemoteKey::Info, 700, true);
    step(app.wait_for_gone(DETAILS, Duration::from_secs(2)));
    assert_eq!(logged("action=Some(ChannelUp)"), zaps);
}

#[test]
fn long_back_closing_details_guards_release_after_timeout() {
    const DETAILS: &str = "id:description-scroll >> text:/\\S/";
    let Some(home) = tv_isolated!() else { return };
    let (mut fixture, lifetime, _) = tv(home, |settings| {
        settings
            .set(
                keys::KEY_OVERRIDES.as_str(),
                Value::KeyBindings(vec![
                    KeyBinding::new(Some("player"), "back", PressKind::Long, "show_details"),
                    KeyBinding::new(Some("player"), "record", PressKind::Short, "show_details"),
                ]),
            )
            .unwrap();
    });
    let app = &mut fixture.app;
    first_channel_fullscreen(app, &lifetime);
    for repeats in [true, false] {
        step(app.remote_tap(RemoteKey::Record));
        step(app.wait_for(DETAILS));
        if repeats {
            step(app.remote_phase_timed(RemoteKey::Back, KeyPhase::Down, 1_000));
            step(app.run_for(Duration::from_millis(450)));
            step(app.remote_phase_timed(RemoteKey::Back, KeyPhase::Repeat, 1_450));
        } else {
            step(app.remote_phase(RemoteKey::Back, KeyPhase::Down));
            step(app.run_for(Duration::from_millis(700)));
        }
        step(app.wait_for_gone(DETAILS, Duration::from_secs(2)));
        step(app.run_for(Duration::from_secs(6)));
        let before = logged("released after a long back; no step back");
        if repeats {
            step(app.remote_phase_timed(RemoteKey::Back, KeyPhase::Up, 7_450));
        } else {
            step(app.remote_phase(RemoteKey::Back, KeyPhase::Up));
        }
        step(app.back());
        assert_eq!(
            logged("released after a long back; no step back"),
            before + 1
        );
    }
    let before = logged("released after a long back; no step back");
    step(app.remote_blur());
    step(app.back());
    assert_eq!(
        logged("released after a long back; no step back"),
        before,
        "a released key must not arm the guard again on blur"
    );
}

#[test]
fn a_cancelled_long_back_does_not_swallow_an_independent_back() {
    const DETAILS: &str = "id:description-scroll >> text:/\\S/";
    let Some(home) = tv_isolated!() else { return };
    let (mut fixture, lifetime, player) = tv(home, |settings| {
        settings
            .set(
                keys::KEY_OVERRIDES.as_str(),
                Value::KeyBindings(vec![KeyBinding::new(
                    Some("player"),
                    "back",
                    PressKind::Long,
                    "show_details",
                )]),
            )
            .unwrap();
    });
    let app = &mut fixture.app;
    // The stored guide window can replace the program details mounted
    // from the first-screen schedule. Let it publish before opening them.
    step(app.wait_outside(
        "stored guide window adopted",
        Duration::from_secs(10),
        || iptv_app::startup::marked("guide window shown"),
    ));
    first_channel_fullscreen(app, &lifetime);

    step(app.remote_phase_timed(RemoteKey::Back, KeyPhase::Down, 1_000));
    step(app.run_for(Duration::from_millis(450)));
    step(app.remote_phase_timed(RemoteKey::Back, KeyPhase::Repeat, 1_450));
    step(app.wait_for(DETAILS));
    let guard = "released after a long back; no step back";
    let swallowed = logged(guard);
    step(app.remote_phase_timed(RemoteKey::Back, KeyPhase::Cancel, 1_500));
    assert!(shows(app, DETAILS), "cancel sends no secondary Back");

    // This is a new platform-only Back without a hardware Down, as is
    // possible for a touch gesture. It does not belong to the canceled key.
    step(app.back());
    assert_eq!(logged(guard), swallowed, "the new gesture is independent");
    step(app.wait_for_gone(DETAILS, Duration::from_secs(2)));
    persistent(app, &lifetime, player);
}

/// A Long Back that acted, then the app leaves Active before its release:
/// the release goes to whatever covered the app, never to Patina. The
/// first Back after returning is the viewer's next step, not that release.
#[test]
fn a_long_back_held_across_leaving_active_does_not_swallow_the_next_back() {
    const DETAILS: &str = "id:description-scroll >> text:/\\S/";
    let Some(home) = tv_isolated!() else { return };
    let (mut fixture, lifetime, player) = tv(home, |settings| {
        settings
            .set(
                keys::KEY_OVERRIDES.as_str(),
                Value::KeyBindings(vec![KeyBinding::new(
                    Some("player"),
                    "back",
                    PressKind::Long,
                    "show_details",
                )]),
            )
            .unwrap();
    });
    let app = &mut fixture.app;
    step(app.wait_outside(
        "stored guide window adopted",
        Duration::from_secs(10),
        || iptv_app::startup::marked("guide window shown"),
    ));
    first_channel_fullscreen(app, &lifetime);

    step(app.remote_phase_timed(RemoteKey::Back, KeyPhase::Down, 1_000));
    step(app.run_for(Duration::from_millis(450)));
    step(app.remote_phase_timed(RemoteKey::Back, KeyPhase::Repeat, 1_450));
    step(app.wait_for(DETAILS));
    let guard = "released after a long back; no step back";
    let swallowed = logged(guard);
    step(app.set_environment("leave Patina with Back held", |env| {
        env.lifecycle = nsh_core::platform::Lifecycle::Inactive;
    }));
    // `set_environment` applies the change and runs its effects before it
    // returns (the exit prompt test asserts right after Inactive, too), so
    // `lifecycle_lost` has run by here.
    step(app.set_environment("return to Patina", |env| {
        env.lifecycle = nsh_core::platform::Lifecycle::Active;
    }));
    assert!(shows(app, DETAILS), "leaving Active sends no Back");

    // A platform-only Back (a touch gesture) well inside the guard's
    // timeout. The held key's release never reached Patina.
    step(app.back());
    // The Back's effect first (the details close), so the log read below
    // cannot pass early on a swallow that has not logged yet.
    step(app.wait_for_gone(DETAILS, Duration::from_secs(2)));
    assert_eq!(logged(guard), swallowed, "the next Back is the viewer's");
    persistent(app, &lifetime, player);
}

/// Over the info card Info showed, Hold OK opens the play bar, as it does
/// over the play bar: the strip is for the video alone (#770).
#[test]
fn hold_ok_over_the_info_card_opens_the_play_bar_not_the_strip() {
    let Some(home) = tv_isolated!() else { return };
    let (mut fixture, lifetime, player) = tv_with(home, |_| {}, watched_c_then_b);
    let app = &mut fixture.app;
    first_channel_fullscreen(app, &lifetime);
    step(app.remote_tap(RemoteKey::Info));
    step(app.wait_for("id:player-card"));
    hold(app, RemoteKey::Ok, 700, true);
    step(app.run_for(Duration::from_millis(100)));
    assert!(!shows(app, "id:recent-strip"), "the strip over the card");
    assert!(selected(app, "play-bar-play-pause"), "the play bar");
    assert_eq!(logged("recent strip: open"), 0);
    persistent(app, &lifetime, player);
}

/// Info over the strip is Info's first press, the info card: the strip is
/// not the play bar, over which Info opens the program's details (#770).
/// The strip goes as the card comes: Left, Right and OK no longer act on
/// it.
#[test]
fn info_over_the_strip_shows_the_info_card_not_the_details() {
    const DETAILS: &str = "id:description-scroll >> text:/\\S/";
    let Some(home) = tv_isolated!() else { return };
    let (mut fixture, lifetime, player) = tv_with(home, |_| {}, watched_c_then_b);
    let app = &mut fixture.app;
    first_channel_fullscreen(app, &lifetime);
    hold(app, RemoteKey::Ok, 700, true);
    assert!(shows(app, "id:recent-strip"));
    step(app.remote_tap(RemoteKey::Info));
    step(app.run_for(Duration::from_millis(300)));
    assert!(!shows(app, DETAILS), "one Info press opened the details");
    step(app.wait_for("id:player-card"));
    assert!(!shows(app, "id:recent-strip"), "the strip under the card");
    // On the strip, Left then OK would open the guide; Right then OK
    // would play a channel from it. They go to the video now.
    let strip_keys = logged("ctx=Controls");
    step(app.remote_tap(RemoteKey::Left));
    step(app.remote_tap(RemoteKey::Right));
    step(app.remote_tap(RemoteKey::Ok));
    step(app.run_for(Duration::from_millis(500)));
    assert_eq!(
        logged("ctx=Controls"),
        strip_keys,
        "the strip took the keys"
    );
    assert_eq!(logged("recent strip: guide"), 0);
    assert_eq!(logged("recent strip: channel"), 0);
    assert!(!shows(app, "id:recent-strip"));
    persistent(app, &lifetime, player);
}

#[test]
fn a_press_belongs_to_its_owner_and_a_prompt_takes_its_keys() {
    let Some(home) = tv_isolated!() else { return };
    let (mut fixture, lifetime, player) = tv_with(
        home,
        |settings| {
            bind_ok_to_info_card(settings);
            settings
                .set("parental.pin_input", Value::Enum("number_keys".into()))
                .unwrap();
            settings
                .set("parental.live_enabled", Value::Bool(true))
                .unwrap();
            settings
                .set("guide.stay_on_guide", Value::Bool(true))
                .unwrap();
        },
        protect_local_c,
    );
    let app = &mut fixture.app;
    step(app.remote_tap(RemoteKey::Ok));
    plays(app, &lifetime, "http://example.test/a", 1);

    // OK held in the guide while a tap on Local C opens its PIN prompt; OK
    // goes up while the prompt shows; the prompt is canceled before the
    // hold would have been long: no menu by a late timer.
    step(app.remote_phase(RemoteKey::Ok, KeyPhase::Down));
    step(app.press("id:guide-ui >> label:Local C"));
    step(app.run_for(Duration::from_millis(300)));
    step(app.wait_for(PIN));
    step(app.remote_phase(RemoteKey::Ok, KeyPhase::Up));
    step(app.back());
    step(app.wait_for_gone(PIN, Duration::from_secs(2)));
    step(app.run_for(Duration::from_millis(600)));
    assert!(!menu_open(app), "no menu after the key went up");
    assert_eq!(logged("long press by timer"), 0);

    // On a PIN prompt the platform's Back closes it once: the raw Back is
    // not a second step back (to the groups). OK on the focused Local C.
    step(app.remote_tap(RemoteKey::Ok));
    step(app.run_for(Duration::from_millis(300)));
    step(app.wait_for(PIN));
    step(app.remote_tap(RemoteKey::Back));
    step(app.back());
    step(app.wait_for_gone(PIN, Duration::from_secs(2)));
    step(app.remote_tap(RemoteKey::Right));
    assert_eq!(
        logged("key=right phase=Down ctx=Guide"),
        1,
        "still on the channels after one step back"
    );
    step(app.remote_tap(RemoteKey::Left));

    // OK that submits the PIN, held: its repeats neither start a hold
    // (the play bar) nor act anywhere.
    step(app.remote_tap(RemoteKey::Ok));
    step(app.run_for(Duration::from_millis(300)));
    step(app.wait_for(PIN));
    for digit in [2, 4, 6, 8] {
        step(app.remote_tap(RemoteKey::Digit(digit)));
    }
    step(app.remote_phase(RemoteKey::Ok, KeyPhase::Down));
    step(app.wait_for_gone(PIN, Duration::from_secs(20)));
    for _ in 0..18 {
        step(app.run_for(Duration::from_millis(50)));
        step(app.remote_phase(RemoteKey::Ok, KeyPhase::Repeat));
    }
    step(app.remote_phase(RemoteKey::Ok, KeyPhase::Up));
    // (Opens are not counted here: the headless player reports no state,
    // so a long wait lets the stall recovery retry the previous stream.)
    lifetime.wait(app, "Local C plays", Duration::from_secs(10), |l| {
        source(l) == Some("http://example.test/c")
    });
    assert!(
        !shows(app, "id:play-bar-layer"),
        "no hold from the PIN's OK"
    );
    assert!(!shows(app, "id:player-card"), "no tap from the PIN's OK");
    assert!(!menu_open(app), "no menu from the PIN's OK");
    // OK on the playing Local C: full screen.
    step(app.remote_tap(RemoteKey::Ok));
    step(app.wait_for("id:player-banner"));
    step(app.run_for(Duration::from_millis(3_500)));

    // The card and the strip are both Controls: OK held on the card while
    // a tap opens More controls does not press the strip's first control
    // (Search) on release.
    step(app.remote_tap(RemoteKey::Ok));
    step(app.wait_for("id:player-actions"));
    step(app.remote_phase(RemoteKey::Ok, KeyPhase::Down));
    step(app.press("id:player-actions >> text:More controls"));
    step(app.remote_phase(RemoteKey::Ok, KeyPhase::Up));
    assert!(
        !shows(app, "id:search-screen"),
        "nothing pressed on the strip"
    );
    step(app.back());

    // Back held on the card while a tap takes its TV guide action: its
    // release does not also step back in the guide (Android's own Back
    // follows the raw release; here `back`).
    step(app.remote_tap(RemoteKey::Ok));
    step(app.wait_for("id:player-actions"));
    step(app.remote_phase(RemoteKey::Back, KeyPhase::Down));
    step(app.press("id:player-actions >> text:TV guide"));
    step(app.remote_phase(RemoteKey::Back, KeyPhase::Up));
    step(app.back());
    assert_eq!(logged("released after a long back; no step back"), 1);
    step(app.remote_tap(RemoteKey::Right));
    assert_eq!(
        logged("key=right phase=Down ctx=Guide"),
        2,
        "still on the channels"
    );
    persistent(app, &lifetime, player);
}

#[test]
fn holds_keep_their_card_decide_once_and_menu_does_not_toggle() {
    let Some(home) = tv_isolated!() else { return };
    let (mut fixture, lifetime, player) = tv(home, |settings| {
        bind_ok_to_info_card(settings);
        // The card's own timeout is shorter than the long press.
        settings
            .set("player.controls_panel_timeout", Value::secs(1))
            .unwrap();
        settings.set("remote.long_press", Value::ms(2_000)).unwrap();
    });
    let app = &mut fixture.app;

    // A held Menu opens the guide's menu once; its repeats leave it open.
    hold(app, RemoteKey::Menu, 450, true);
    assert!(menu_open(app), "the menu stays open through the repeats");
    step(app.back());
    assert!(!menu_open(app));

    first_channel_fullscreen(app, &lifetime);
    // A tap of OK held 1.5 s on the card's TV guide action (a remote with
    // no repeats): the card outlives its 1 s timeout and the release
    // presses the action.
    step(app.remote_tap(RemoteKey::Ok));
    step(app.wait_for("id:player-actions"));
    step(app.remote_tap(RemoteKey::Right));
    step(app.remote_phase(RemoteKey::Ok, KeyPhase::Down));
    // One auto-repeat early in the hold, then none (it must not pull the
    // card's deadline back to its own 1 s timeout).
    step(app.run_for(Duration::from_millis(400)));
    step(app.remote_phase(RemoteKey::Ok, KeyPhase::Repeat));
    step(app.run_for(Duration::from_millis(1_100)));
    assert!(shows(app, "id:player-card"), "the held key keeps the card");
    step(app.remote_phase(RemoteKey::Ok, KeyPhase::Up));
    step(app.wait_for_gone("id:player-card", Duration::from_secs(2)));
    assert!(!shows(app, "id:player-banner"), "the guide, not the video");

    // On the play bar, a hold decided by its repeat returns focus to
    // Play/pause, as one decided by the timer does.
    step(app.remote_tap(RemoteKey::Ok));
    step(app.wait_for("id:player-banner"));
    step(app.remote_tap(RemoteKey::Menu));
    step(app.wait_for("id:play-bar-layer"));
    step(app.remote_tap(RemoteKey::Right));
    assert!(!selected(app, "play-bar-play-pause"));
    // Earlier presses' timers have run, so only a repeat can decide.
    step(app.run_for(Duration::from_millis(2_100)));
    assert!(shows(app, "id:play-bar-layer"));
    step(app.remote_phase(RemoteKey::Ok, KeyPhase::Repeat));
    step(app.run_for(Duration::from_millis(2_050)));
    step(app.remote_phase(RemoteKey::Ok, KeyPhase::Repeat));
    assert!(
        selected(app, "play-bar-play-pause"),
        "the hold refocuses Play/pause"
    );
    assert_eq!(
        logged("key=ok phase=Repeat ctx=Controls action=Some(ShowControls)"),
        1
    );
    step(app.remote_phase(RemoteKey::Ok, KeyPhase::Up));
    assert_eq!(logged("play bar: Play or pause"), 0);
    // Menu held with the bar open hides it; its repeats do not reopen it.
    hold(app, RemoteKey::Menu, 300, true);
    assert!(
        !shows(app, "id:play-bar-layer"),
        "Menu's repeats leave it hidden"
    );
    assert_eq!(iptv_app::player_opens(0), 1);
    persistent(app, &lifetime, player);
}

#[test]
fn a_back_or_ok_held_into_a_pin_prompt_stays_cut_short() {
    let Some(home) = tv_isolated!() else { return };
    let (mut fixture, lifetime, player) = tv_with(
        home,
        |settings| {
            bind_ok_to_info_card(settings);
            settings
                .set("parental.live_enabled", Value::Bool(true))
                .unwrap();
            settings
                .set("guide.stay_on_guide", Value::Bool(true))
                .unwrap();
        },
        protect_local_c,
    );
    let app = &mut fixture.app;
    step(app.remote_tap(RemoteKey::Ok));
    plays(app, &lifetime, "http://example.test/a", 1);

    // Back down in the guide, a tap opens Local C's PIN prompt, Back goes
    // up under it: Android's Back on that release does not dismiss the
    // prompt the press never saw.
    step(app.remote_phase(RemoteKey::Back, KeyPhase::Down));
    step(app.press("id:guide-ui >> label:Local C"));
    step(app.run_for(Duration::from_millis(300)));
    step(app.wait_for(PIN));
    step(app.remote_phase(RemoteKey::Back, KeyPhase::Up));
    step(app.back());
    assert!(shows(app, PIN), "the earlier Back leaves the prompt open");
    // A fresh Back closes it (and finds no guard left armed).
    step(app.remote_tap(RemoteKey::Back));
    step(app.back());
    step(app.wait_for_gone(PIN, Duration::from_secs(2)));

    // A Back guard armed by a dropped Back whose callback never came: a
    // fresh Back on a PIN prompt still closes it.
    step(app.remote_tap(RemoteKey::Up));
    step(app.remote_tap(RemoteKey::Up));
    step(app.remote_tap(RemoteKey::Ok));
    step(app.wait_for("id:player-banner"));
    step(app.remote_tap(RemoteKey::Ok));
    step(app.wait_for("id:player-actions"));
    step(app.remote_phase(RemoteKey::Back, KeyPhase::Down));
    step(app.press("id:player-actions >> text:TV guide"));
    step(app.remote_phase(RemoteKey::Back, KeyPhase::Up));
    // (No platform Back follows: Android canceled it.) OK on Local C.
    step(app.remote_tap(RemoteKey::Down));
    step(app.remote_tap(RemoteKey::Down));
    step(app.remote_tap(RemoteKey::Ok));
    step(app.run_for(Duration::from_millis(300)));
    step(app.wait_for(PIN));
    step(app.remote_tap(RemoteKey::Back));
    step(app.back());
    step(app.wait_for_gone(PIN, Duration::from_secs(2)));

    // OK held in the guide while a tap opens the prompt; a repeat reaches
    // the prompt; a touch cancels it while OK is still down: the next
    // repeats and the release choose nothing.
    step(app.remote_phase(RemoteKey::Ok, KeyPhase::Down));
    step(app.press("id:guide-ui >> label:Local C"));
    step(app.run_for(Duration::from_millis(300)));
    step(app.wait_for(PIN));
    step(app.remote_phase(RemoteKey::Ok, KeyPhase::Repeat));
    step(app.press("id:parental-cancel"));
    step(app.wait_for_gone(PIN, Duration::from_secs(2)));
    let selects = logged("key=ok phase=Up ctx=Guide action=Some(Select)");
    for _ in 0..3 {
        step(app.run_for(Duration::from_millis(50)));
        step(app.remote_phase(RemoteKey::Ok, KeyPhase::Repeat));
    }
    step(app.remote_phase(RemoteKey::Ok, KeyPhase::Up));
    step(app.run_for(Duration::from_millis(600)));
    assert_eq!(
        logged("key=ok phase=Up ctx=Guide action=Some(Select)"),
        selects,
        "the cut-short OK selects nothing"
    );
    assert!(!shows(app, PIN), "no prompt reopened");
    assert!(!menu_open(app), "no menu by a new hold");
    persistent(app, &lifetime, player);
}

#[test]
fn touch_around_a_held_key_leaves_it_cut_short_and_back_with_its_prompt() {
    let Some(home) = tv_isolated!() else { return };
    let (mut fixture, lifetime, player) = tv_with(
        home,
        |settings| {
            settings
                .set("parental.live_enabled", Value::Bool(true))
                .unwrap();
            settings
                .set("guide.stay_on_guide", Value::Bool(true))
                .unwrap();
            // Holds outlast a prompt opened and closed by touch.
            settings.set("remote.long_press", Value::ms(2_000)).unwrap();
        },
        protect_local_c,
    );
    let app = &mut fixture.app;
    step(app.remote_tap(RemoteKey::Ok));
    plays(app, &lifetime, "http://example.test/a", 1);
    let swallowed = "released after a long back; no step back";
    let on_channels = "key=right phase=Down ctx=Guide";

    // OK held in the guide while touch opens Local C's PIN prompt and
    // cancels it, no key reaching the prompt; OK goes up before its hold
    // would be long: the prompt took the press, so the release chooses
    // nothing (it would open the prompt again).
    let select = "key=ok phase=Up ctx=Guide action=Some(Select)";
    let selects = logged(select);
    step(app.remote_phase(RemoteKey::Ok, KeyPhase::Down));
    step(app.press("id:guide-ui >> label:Local C"));
    step(app.run_for(Duration::from_millis(300)));
    step(app.wait_for(PIN));
    step(app.press("id:parental-cancel"));
    step(app.wait_for_gone(PIN, Duration::from_secs(2)));
    step(app.remote_phase(RemoteKey::Ok, KeyPhase::Up));
    step(app.run_for(Duration::from_millis(300)));
    assert_eq!(logged(select), selects, "the cut-short OK selects nothing");
    assert!(!shows(app, PIN), "no prompt reopened");

    // Back held likewise, its hold timer running out under the prompt:
    // after touch cancels the prompt, Android's Back on the release does
    // not step back from the guide.
    let before = logged(swallowed);
    step(app.remote_phase(RemoteKey::Back, KeyPhase::Down));
    step(app.press("id:guide-ui >> label:Local C"));
    step(app.run_for(Duration::from_millis(300)));
    step(app.wait_for(PIN));
    step(app.run_for(Duration::from_millis(2_000)));
    step(app.press("id:parental-cancel"));
    step(app.wait_for_gone(PIN, Duration::from_secs(2)));
    step(app.remote_phase(RemoteKey::Back, KeyPhase::Up));
    step(app.back());
    assert_eq!(logged(swallowed), before + 1, "the release takes no step");
    let rights = logged(on_channels);
    step(app.remote_tap(RemoteKey::Right));
    assert_eq!(logged(on_channels), rights + 1, "still on the channels");
    step(app.remote_tap(RemoteKey::Left));

    // Back pressed in the prompt, which touch then cancels while Back is
    // down: its repeats past the hold do nothing (no Long Back to the
    // video), and Android's Back on its release closes nothing beneath.
    step(app.remote_tap(RemoteKey::Ok));
    step(app.run_for(Duration::from_millis(300)));
    step(app.wait_for(PIN));
    step(app.remote_phase(RemoteKey::Back, KeyPhase::Down));
    step(app.press("id:parental-cancel"));
    step(app.wait_for_gone(PIN, Duration::from_secs(2)));
    for _ in 0..44 {
        step(app.run_for(Duration::from_millis(50)));
        step(app.remote_phase(RemoteKey::Back, KeyPhase::Repeat));
    }
    let before = logged(swallowed);
    step(app.remote_phase(RemoteKey::Back, KeyPhase::Up));
    step(app.back());
    assert_eq!(
        logged("key=back phase=Repeat"),
        0,
        "its repeats reach nothing"
    );
    assert!(!shows(app, "id:player-banner"), "no Long Back to the video");
    assert_eq!(logged(swallowed), before + 1, "the release takes no step");
    let rights = logged(on_channels);
    step(app.remote_tap(RemoteKey::Right));
    assert_eq!(logged(on_channels), rights + 1, "still on the channels");
    step(app.remote_tap(RemoteKey::Left));

    // A canceled raw release gets no platform callback. A new PIN's
    // platform-only Back must work without a fresh physical Down.
    step(app.press("id:guide-ui >> label:Local C"));
    step(app.run_for(Duration::from_millis(300)));
    step(app.wait_for(PIN));
    step(app.remote_phase_timed(RemoteKey::Back, KeyPhase::Down, 1_000));
    step(app.press("id:parental-cancel"));
    step(app.wait_for_gone(PIN, Duration::from_secs(2)));
    let before = logged(swallowed);
    step(app.remote_phase_timed(RemoteKey::Back, KeyPhase::Cancel, 1_100));
    let rights = logged(on_channels);
    step(app.remote_tap(RemoteKey::Right));
    assert_eq!(logged(on_channels), rights + 1, "still on channels");
    step(app.remote_tap(RemoteKey::Left));
    step(app.press("id:guide-ui >> label:Local C"));
    step(app.run_for(Duration::from_millis(300)));
    step(app.wait_for(PIN));
    step(app.back());
    step(app.wait_for_gone(PIN, Duration::from_secs(2)));
    assert_eq!(logged(swallowed), before);

    // Back held in the guide, touch opens the prompt, Right is tapped in
    // it, then Back goes up: Right's press does not lose Back's release,
    // so Android's Back on it leaves the prompt open.
    step(app.remote_phase(RemoteKey::Back, KeyPhase::Down));
    step(app.press("id:guide-ui >> label:Local C"));
    step(app.run_for(Duration::from_millis(300)));
    step(app.wait_for(PIN));
    step(app.remote_tap(RemoteKey::Right));
    step(app.remote_phase(RemoteKey::Back, KeyPhase::Up));
    step(app.back());
    assert!(shows(app, PIN), "the earlier Back leaves the prompt open");
    step(app.remote_tap(RemoteKey::Back));
    step(app.back());
    step(app.wait_for_gone(PIN, Duration::from_secs(2)));

    // Back held, OK pressed over it (Back's press is replaced), then
    // touch opens the prompt: Back, still down, is cut short too.
    step(app.remote_phase(RemoteKey::Back, KeyPhase::Down));
    step(app.remote_phase(RemoteKey::Ok, KeyPhase::Down));
    step(app.press("id:guide-ui >> label:Local C"));
    step(app.run_for(Duration::from_millis(300)));
    step(app.wait_for(PIN));
    step(app.remote_phase(RemoteKey::Ok, KeyPhase::Up));
    step(app.remote_phase(RemoteKey::Back, KeyPhase::Up));
    step(app.back());
    assert!(shows(app, PIN), "the replaced Back leaves the prompt open");
    step(app.remote_tap(RemoteKey::Back));
    step(app.back());
    step(app.wait_for_gone(PIN, Duration::from_secs(2)));
    persistent(app, &lifetime, player);
}

#[test]
fn a_zap_or_menu_during_a_hold_does_not_cut_it_short_or_restart_it() {
    let Some(home) = tv_isolated!() else { return };
    let (mut fixture, lifetime, player) = tv(home, |settings| {
        bind_ok_to_info_card(settings);
        // The card's own timeout is shorter than the long press.
        settings
            .set("player.controls_panel_timeout", Value::secs(1))
            .unwrap();
        settings.set("remote.long_press", Value::ms(2_000)).unwrap();
    });
    let app = &mut fixture.app;
    first_channel_fullscreen(app, &lifetime);

    // A zap queued from the card, then OK held on its TV guide action
    // before the zap commits: the zap's banner restarts the card's own
    // timer, not the held key's, so the card outlives both and the
    // release presses the action.
    step(app.remote_tap(RemoteKey::Ok));
    step(app.wait_for("id:player-actions"));
    step(app.remote_tap(RemoteKey::Right));
    step(app.remote_tap(RemoteKey::Up));
    step(app.remote_phase(RemoteKey::Ok, KeyPhase::Down));
    step(app.run_for(Duration::from_millis(1_500)));
    // The zap finishes on a worker. Waiting for it must leave the held key
    // at 1,500 ms, even if the worker is slow to publish its result.
    lifetime.wait(
        app,
        "the queued channel opens",
        Duration::from_secs(10),
        |l| source(l) == Some("http://example.test/b") && iptv_app::player_opens(0) >= 2,
    );
    assert_eq!(iptv_app::player_opens(0), 2);
    assert!(shows(app, "id:player-card"), "the held key keeps the card");
    step(app.remote_phase(RemoteKey::Ok, KeyPhase::Up));
    step(app.wait_for_gone("id:player-card", Duration::from_secs(2)));
    assert!(!shows(app, "id:player-banner"), "the guide, not the video");

    // Right held on the card, OK goes down, then Right goes up: Right's
    // release leaves OK's hold of the card as it is.
    step(app.remote_tap(RemoteKey::Ok));
    step(app.wait_for("id:player-banner"));
    step(app.remote_tap(RemoteKey::Ok));
    step(app.wait_for("id:player-actions"));
    step(app.remote_phase(RemoteKey::Right, KeyPhase::Down));
    step(app.remote_phase(RemoteKey::Ok, KeyPhase::Down));
    step(app.remote_phase(RemoteKey::Right, KeyPhase::Up));
    step(app.run_for(Duration::from_millis(1_500)));
    assert!(shows(app, "id:player-card"), "the held OK keeps the card");
    step(app.remote_phase(RemoteKey::Ok, KeyPhase::Up));
    step(app.wait_for_gone("id:player-card", Duration::from_secs(2)));
    assert!(!shows(app, "id:player-banner"), "the guide, not the video");

    // OK held on the play bar, Menu pressed over it (the bar hides): OK's
    // later repeats and release, now on the video, start no press of
    // their own (no info card).
    step(app.remote_tap(RemoteKey::Ok));
    step(app.wait_for("id:player-banner"));
    step(app.remote_tap(RemoteKey::Menu));
    step(app.wait_for("id:play-bar-layer"));
    step(app.remote_phase(RemoteKey::Ok, KeyPhase::Down));
    step(app.run_for(Duration::from_millis(50)));
    step(app.remote_phase(RemoteKey::Ok, KeyPhase::Repeat));
    step(app.remote_tap(RemoteKey::Menu));
    assert!(!shows(app, "id:play-bar-layer"), "Menu hid the bar");
    for _ in 0..3 {
        step(app.run_for(Duration::from_millis(50)));
        step(app.remote_phase(RemoteKey::Ok, KeyPhase::Repeat));
    }
    step(app.remote_phase(RemoteKey::Ok, KeyPhase::Up));
    assert!(
        !shows(app, "id:player-actions"),
        "the displaced OK opens no card"
    );
    persistent(app, &lifetime, player);
}

#[test]
fn a_cancelled_play_bar_release_neither_activates_nor_steals_another_hold() {
    const PLAY: &str = "id:play-bar-play-pause";
    let Some(home) = tv_isolated!() else { return };
    let (mut fixture, lifetime, player) = tv(home, |_| {});
    let app = &mut fixture.app;
    first_channel_fullscreen(app, &lifetime);
    step(app.remote_tap(RemoteKey::Menu));
    step(app.wait_for(PLAY));
    assert!(selected(app, "play-bar-play-pause"));

    let pauses = logged("play bar: Play or pause");
    step(app.remote_phase_timed(RemoteKey::Ok, KeyPhase::Down, 1_000));
    step(app.remote_phase_timed(RemoteKey::Ok, KeyPhase::Cancel, 1_050));
    assert_eq!(
        logged("play bar: Play or pause"),
        pauses,
        "a platform-cancelled release must not activate the focused control"
    );
    step(app.run_for(Duration::from_millis(1_100)));
    assert_eq!(logged("iptv long press by timer:"), 0);

    // A cancelled release of the displaced Right press leaves OK's hold
    // on the bar intact. A long OK moves focus back to Play/pause.
    step(app.remote_phase_timed(RemoteKey::Right, KeyPhase::Down, 2_000));
    assert!(!selected(app, "play-bar-play-pause"));
    step(app.remote_phase_timed(RemoteKey::Ok, KeyPhase::Down, 2_010));
    step(app.remote_phase_timed(RemoteKey::Right, KeyPhase::Cancel, 2_020));
    step(app.run_for(Duration::from_millis(450)));
    step(app.remote_phase_timed(RemoteKey::Ok, KeyPhase::Repeat, 2_460));
    assert!(selected(app, "play-bar-play-pause"));
    step(app.remote_phase_timed(RemoteKey::Ok, KeyPhase::Up, 2_470));
    assert_eq!(logged("play bar: Play or pause"), pauses);

    step(app.remote_tap(RemoteKey::Ok));
    assert_eq!(logged("play bar: Play or pause"), pauses + 1);
    persistent(app, &lifetime, player);
}

#[test]
fn a_cancelled_info_card_release_restores_the_card_timeout() {
    let Some(home) = tv_isolated!() else { return };
    let (mut fixture, lifetime, player) = tv(home, |settings| {
        bind_ok_to_info_card(settings);
        settings
            .set("player.controls_panel_timeout", Value::secs(1))
            .unwrap();
        settings.set("remote.long_press", Value::ms(2_000)).unwrap();
    });
    let app = &mut fixture.app;
    first_channel_fullscreen(app, &lifetime);
    step(app.remote_tap(RemoteKey::Ok));
    step(app.wait_for("id:player-actions >> text:TV guide"));
    step(app.remote_phase_timed(RemoteKey::Right, KeyPhase::Down, 950));

    let select = "key=ok phase=Up ctx=Controls action=Some(Select)";
    let selects = logged(select);
    step(app.remote_phase_timed(RemoteKey::Ok, KeyPhase::Down, 1_000));
    step(app.remote_phase_timed(RemoteKey::Right, KeyPhase::Cancel, 1_050));
    step(app.run_for(Duration::from_millis(1_500)));
    assert!(
        shows(app, "id:player-card"),
        "cancelling Right must leave OK's deadline in place after the card's idle timeout"
    );
    step(app.remote_phase_timed(RemoteKey::Ok, KeyPhase::Cancel, 2_500));
    assert_eq!(
        logged(select),
        selects,
        "a platform-cancelled release must not activate TV guide"
    );
    step(app.run_for(Duration::from_millis(100)));
    step(app.wait_for_gone("id:player-card", Duration::from_secs(2)));
    step(app.run_for(Duration::from_millis(1_100)));
    assert_eq!(logged("iptv long press by timer:"), 0);
    persistent(app, &lifetime, player);
}

/// A desktop keyboard's Enter held on a PIN prompt: the keystroke that
/// closed the prompt does not fire again on its auto-repeats, and a fresh
/// press does. (The headless keyboard sends no repeats: what is checked is
/// the binding's repeat rule, which the platform's keymap follows.)
#[test]
fn a_keyboard_key_a_prompt_took_holds_its_repeats_until_pressed_again() {
    let Some(home) = tv_isolated!() else { return };
    let mut settings = Settings::new();
    settings.set("guide.autoplay", Value::Bool(false)).unwrap();
    settings
        .set("general.resume_last_channel", Value::Bool(false))
        .unwrap();
    settings
        .set("parental.pin_input", Value::Enum("number_keys".into()))
        .unwrap();
    settings
        .set("parental.live_enabled", Value::Bool(true))
        .unwrap();
    settings
        .set("guide.stay_on_guide", Value::Bool(true))
        .unwrap();
    let mut fixture =
        personalization::launch_prepared(home, settings, protect_local_c, |_| {}, |_| {});
    let app = &mut fixture.app;
    step(app.open_guide_groups());
    step(app.press_key("right"));
    assert_eq!(iptv_app::keyboard_repeats("enter"), Some(false));
    step(app.press_key("down"));
    step(app.press_key("down"));
    step(app.press_key("enter"));
    step(app.run_for(Duration::from_millis(500)));
    step(app.wait_for(PIN));
    for digit in ["2", "4", "6", "8"] {
        step(app.press_key(digit));
    }
    step(app.press_key("enter"));
    step(app.wait_for_gone(PIN, Duration::from_secs(20)));
    assert_eq!(
        iptv_app::keyboard_repeats("enter"),
        Some(false),
        "the Enter that submitted the PIN repeats nowhere"
    );
    assert_eq!(iptv_app::keyboard_repeats("8"), Some(false));
    assert_eq!(iptv_app::keyboard_repeats("down"), Some(true));
    // A fresh press acts, while held Enter remains a single activation.
    step(app.press_key("enter"));
    assert_eq!(iptv_app::keyboard_repeats("enter"), Some(false));
}

/// "Sound follows the selected tile" (#179) by a remote alone: the rail's
/// Settings, the Playback page, Down to its row, and OK turns it on, and
/// it is saved; OK again turns it off.
#[test]
fn a_remote_changes_the_sound_follows_the_selected_tile_row() {
    use crate::multiview_heard::{follows_on, saved_follows, to_follows_row};
    let Some(home) = tv_isolated!() else { return };
    let path = home.data_dir().join("settings.json");
    let (mut fixture, _, _) = tv(home, |_| {});
    let app = &mut fixture.app;
    // Left from the channels to the groups, then the rail; Settings is
    // its last item.
    for _ in 0..2 {
        step(app.remote_tap(RemoteKey::Left));
    }
    step(app.wait_for("id:navigation-rail >> text:Settings"));
    for _ in 0..12 {
        step(app.remote_tap(RemoteKey::Down));
    }
    step(app.remote_tap(RemoteKey::Ok));
    step(app.wait_for("id:settings-screen"));
    // The pages open on General; Playback is the fifth.
    step(app.wait_for("text:Play the last channel on start"));
    for _ in 0..4 {
        step(app.remote_tap(RemoteKey::Down));
    }
    to_follows_row(app, |app, key| {
        let key = match key {
            "right" => RemoteKey::Right,
            _ => RemoteKey::Down,
        };
        step(app.remote_tap(key));
    });
    assert!(!follows_on(app), "off by default");
    step(app.remote_tap(RemoteKey::Ok));
    saved_follows(app, &path, true);
    assert!(follows_on(app));
    step(app.remote_tap(RemoteKey::Ok));
    saved_follows(app, &path, false);
    assert!(!follows_on(app));
}

#[path = "../../../iptv-nav/tests/support/remote_trace.rs"]
mod remote_trace;

#[test]
fn a_late_release_cannot_apply_the_displaced_guide_press() {
    use iptv_nav::{Phase, RemoteKey as NavKey};

    let Some(home) = tv_isolated!() else { return };
    let (mut fixture, lifetime, player) = tv(home, |_| {});
    let app = &mut fixture.app;
    let mut last = 0;
    let right_before = logged("action=Some(MoveRight)");
    for (at, key, phase) in remote_trace::LATE_RELEASE {
        step(app.run_for(Duration::from_millis(at - last)));
        last = at;
        let key = match key {
            NavKey::Left => RemoteKey::Left,
            NavKey::Right => RemoteKey::Right,
            _ => unreachable!("the trace uses guide arrows"),
        };
        let phase = match phase {
            Phase::Down => KeyPhase::Down,
            Phase::Up => KeyPhase::Up,
            Phase::Repeat => KeyPhase::Repeat,
        };
        step(app.remote_phase(key, phase));
    }
    assert_eq!(logged("action=Some(MoveRight)") - right_before, 1);
    assert_eq!(logged("action=Some(MoveLeft)"), 0);
    assert!(!iptv_app::player_has_source(0));
    persistent(app, &lifetime, player);
}

#[test]
fn fullscreen_channel_browse_shows_logos_and_skips_hidden_builtin_categories() {
    let Some(home) = tv_isolated!() else { return };
    const LOGO: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24"><circle cx="12" cy="12" r="10" fill="#2468ab"/></svg>"##;
    let server = crate::support::Server::start(&[("/logo.svg", LOGO.to_owned())]);
    let playlist =
        personalization::M3U.replace("http://example.test/logo.svg", &server.url("/logo.svg"));
    let (mut fixture, _, _) = tv_with(
        home,
        |settings| {
            for key in [
                keys::SHOW_FAVORITES,
                keys::SHOW_RECENT,
                keys::SHOW_ALL_CHANNELS,
            ] {
                settings.set(key.as_str(), Value::Bool(false)).unwrap();
            }
        },
        |path, source| {
            let m3u = iptv_providers::m3u::parse_m3u(&playlist);
            crate::isolated::open_database(path)
                .unwrap()
                .replace_catalog(source, &m3u.groups, &m3u.channels.items, &[], &[])
                .unwrap();
        },
    );
    let app = &mut fixture.app;
    let groups = "id:guide-groups";
    let player_groups = "id:channel-list-groups";
    let logos = Arc::new(Mutex::new(std::collections::HashSet::new()));
    let mounted = logos.clone();
    app.observe(move |_, batch| {
        let mut mounted = mounted.lock().unwrap();
        for item in &batch.items {
            if let nsh_core::MountItem::Image { id, source, .. } = item {
                if source
                    .as_ref()
                    .and_then(|image| image.data.as_ref())
                    .is_some_and(|data| data.bytes() == LOGO.as_bytes())
                {
                    mounted.insert(*id);
                } else {
                    mounted.remove(id);
                }
            }
        }
    });
    let has_logo = |screen: &nsh_testing::Screen| {
        let mounted = logos.lock().unwrap();
        screen.layout_nodes().iter().any(|node| {
            node.test_id.as_deref() == Some("player-channel-logo")
                && node.bounds.size.width.0 > 0.0
                && mounted.contains(&node.id)
        })
    };
    let hidden = |app: &crate::Headless, groups: &str| {
        for name in ["Favorites", "Recently watched", "All channels"] {
            assert!(!shows(app, &format!("{groups} >> text:{name}")));
        }
    };

    hold(app, RemoteKey::Left, 700, true);
    step(app.wait_for(&format!("{groups} >> text:News")));
    hidden(app, groups);
    assert!(selected(app, "guide-groups >> role:tab[News]"));
    // The tab marked selected is the list shown: the group the focus
    // rests on (`GROUP_REST`).
    step(app.remote_tap(RemoteKey::Up));
    step(app.run_for(Duration::from_millis(500)));
    assert!(selected(app, "guide-groups >> role:tab[Sport]"));
    step(app.remote_tap(RemoteKey::Down));
    step(app.run_for(Duration::from_millis(500)));
    assert!(selected(app, "guide-groups >> role:tab[News]"));
    step(app.remote_tap(RemoteKey::Right));
    step(app.remote_tap(RemoteKey::Ok));
    step(app.run_for(Duration::from_millis(300)));
    step(app.wait_for("text:▶"));
    step(app.remote_tap(RemoteKey::Ok));

    step(app.remote_tap(RemoteKey::Left));
    step(app.wait_for("id:channel-list >> text:/Local A/"));
    step(app.wait_until("player artwork", Duration::from_secs(5), has_logo));
    step(app.remote_tap(RemoteKey::Left));
    step(app.wait_for(&format!("{player_groups} >> text:News")));
    hidden(app, player_groups);
    step(app.wait_until("player artwork", Duration::from_secs(5), has_logo));
    step(app.remote_tap(RemoteKey::Down));
    step(app.run_for(Duration::from_millis(400)));
    step(app.wait_for("id:channel-list >> text:/Local C/"));
    assert!(selected(app, "channel-list-groups >> role:tab[Sport]"));
    step(
        app.wait_until("no recycled artwork", Duration::from_secs(5), |screen| {
            !has_logo(screen)
        }),
    );
}

fn count_platform_backs(app: &mut crate::Headless) -> Arc<std::sync::atomic::AtomicUsize> {
    let platform_backs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let recorded = platform_backs.clone();
    app.observe(move |_, batch| {
        for item in &batch.items {
            if matches!(
                item,
                nsh_core::MountItem::Command {
                    command: nsh_core::Command::Back,
                    ..
                }
            ) {
                recorded.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
        }
    });
    platform_backs
}

#[test]
fn double_back_arms_only_at_the_rail_and_resets_on_timeout_or_navigation() {
    fn here() {}
    let Some(home) = crate::isolated::run_with_env(
        std::any::type_name_of_val(&here),
        &[
            ("IPTV_TEST_DEVICE_SIGNALS", "1"),
            ("IPTV_TEST_PLATFORM", "android"),
        ],
    ) else {
        return;
    };
    // Fresh Android TV profile: double-Back to exit is enabled by default.
    let (mut fixture, _, _) = tv(home, |_| {});
    let app = &mut fixture.app;
    let platform_backs = count_platform_backs(app);
    let exits = || platform_backs.load(std::sync::atomic::Ordering::Relaxed);
    let prompt = "id:exit-confirmation";
    let back = |app: &mut crate::Headless| {
        step(app.remote_tap(RemoteKey::Back));
        step(app.back());
    };
    hold(app, RemoteKey::Left, 700, true);
    back(app);
    step(app.wait_for("id:navigation-rail >> text:Live TV"));
    assert!(
        !shows(app, prompt),
        "Back into the rail is still navigation"
    );

    back(app);
    step(app.wait_for("text:Press Back again to exit"));
    step(app.run_for(Duration::from_millis(2_050)));
    assert!(!shows(app, prompt), "the pending exit expires");
    assert_eq!(exits(), 0, "expiry does not exit");

    // A later Back after expiry starts a new confirmation rather than exiting.
    back(app);
    step(app.wait_for(prompt));
    assert_eq!(exits(), 0, "Back after expiry re-arms confirmation");
    step(app.remote_tap(RemoteKey::Right));
    assert!(!shows(app, prompt), "navigation cancels a pending exit");
    back(app);
    assert!(
        !shows(app, prompt),
        "Back only returns from Groups to the rail"
    );

    back(app);
    step(app.wait_for(prompt));
    step(app.set_environment("pause", |env| {
        env.lifecycle = nsh_core::platform::Lifecycle::Inactive;
    }));
    assert!(
        !shows(app, prompt),
        "losing foreground input cancels the prompt"
    );
    step(app.set_environment("resume", |env| {
        env.lifecycle = nsh_core::platform::Lifecycle::Active;
    }));

    back(app);
    step(app.wait_for(prompt));
    assert_eq!(exits(), 0, "navigation and expiry never request an exit");
    back(app);
    assert!(!shows(app, prompt), "a second Back clears the pending exit");
    assert_eq!(exits(), 1, "one Back reaches the platform on confirmation");
}

#[test]
fn double_back_opt_out_exits_immediately_on_android_tv() {
    fn here() {}
    let Some(home) = crate::isolated::run_with_env(
        std::any::type_name_of_val(&here),
        &[
            ("IPTV_TEST_DEVICE_SIGNALS", "1"),
            ("IPTV_TEST_PLATFORM", "android"),
        ],
    ) else {
        return;
    };
    let (mut fixture, _, _) = tv(home, |settings| {
        settings
            .set(keys::DOUBLE_BACK_TO_EXIT.as_str(), Value::Bool(false))
            .unwrap();
    });
    let app = &mut fixture.app;
    let prompt = "id:exit-confirmation";
    hold(app, RemoteKey::Left, 700, true);
    step(app.remote_tap(RemoteKey::Back));
    step(app.back());
    step(app.wait_for("id:navigation-rail >> text:Live TV"));

    step(app.remote_tap(RemoteKey::Back));
    let handed = app
        .back()
        .expect_err("saved opt-out hands the first Back on the rail to the platform");
    assert!(handed.contains("nothing to go back from"), "{handed}");
    assert!(
        !shows(app, prompt),
        "saved opt-out suppresses the exit confirmation prompt"
    );
}

#[test]
fn double_back_stays_off_on_android_tablet() {
    fn here() {}
    let Some(home) = crate::isolated::run_with_env(
        std::any::type_name_of_val(&here),
        &[
            ("IPTV_TEST_DEVICE_SIGNALS", "1"),
            ("IPTV_TEST_PLATFORM", "android"),
        ],
    ) else {
        return;
    };
    // Default settings (double_back_to_exit = true), but on an Android tablet
    // rather than Android TV: double-Back is not offered and Back is handed to
    // the platform on the first press.
    let (mut fixture, _, _) = tv(home, |_| {});
    let app = &mut fixture.app;
    crate::device_signals::report(app, "tablet", false, true);
    let prompt = "id:exit-confirmation";
    hold(app, RemoteKey::Left, 700, true);
    step(app.remote_tap(RemoteKey::Back));
    step(app.back());
    step(app.wait_for("id:navigation-rail >> text:Live TV"));

    step(app.remote_tap(RemoteKey::Back));
    let handed = app
        .back()
        .expect_err("non-Android-TV hosts hand the first Back on the rail to the platform");
    assert!(handed.contains("nothing to go back from"), "{handed}");
    assert!(
        !shows(app, prompt),
        "non-Android-TV hosts do not show the double-Back prompt"
    );
}

#[test]
fn player_browse_without_any_categories_keeps_the_channel_list() {
    let Some(home) = tv_isolated!() else { return };
    let (mut fixture, _, _) = tv_with(
        home,
        |settings| {
            for key in [
                keys::SHOW_FAVORITES,
                keys::SHOW_RECENT,
                keys::SHOW_ALL_CHANNELS,
            ] {
                settings.set(key.as_str(), Value::Bool(false)).unwrap();
            }
        },
        |path, source| {
            let text = personalization::M3U
                .replace(" group-title=\"News\"", "")
                .replace(" group-title=\"Sport\"", "");
            let m3u = iptv_providers::m3u::parse_m3u(&text);
            assert!(m3u.groups.is_empty());
            crate::isolated::open_database(path)
                .unwrap()
                .replace_catalog(source, &m3u.groups, &m3u.channels.items, &[], &[])
                .unwrap();
        },
    );
    let app = &mut fixture.app;
    step(app.remote_tap(RemoteKey::Ok));
    step(app.run_for(Duration::from_millis(300)));
    step(app.wait_for("text:▶"));
    step(app.remote_tap(RemoteKey::Ok));
    step(app.remote_tap(RemoteKey::Left));
    step(app.wait_for("id:channel-list >> text:/Local A/"));
    step(app.remote_tap(RemoteKey::Left));
    assert!(!shows(app, "id:channel-list-groups"));
    step(app.remote_tap(RemoteKey::Down));
    step(app.remote_tap(RemoteKey::Ok));
    step(app.run_for(Duration::from_millis(300)));
    step(app.wait_for("id:channel-list >> text:/Local B.*▶/"));
}

/// A large generated playlist for [`group_steps_keep_up_with_the_keys`]:
/// the fixture's channels, then `groups` groups of `per_group` channels.
fn large_playlist(groups: usize, per_group: usize) -> String {
    let mut text = personalization::M3U.to_owned();
    for g in 0..groups {
        for c in 0..per_group {
            text.push_str(&format!(
                "#EXTINF:-1 group-title=\"Generated {g:02}\",Generated {g:02}-{c:03}\n\
                 http://example.test/g{g}/{c}\n"
            ));
        }
    }
    text
}

/// The wall time of each of `presses` taps of `key`, in microseconds.
fn time_taps(app: &mut crate::Headless, key: RemoteKey, presses: usize) -> Vec<u128> {
    (0..presses)
        .map(|_| {
            let at = std::time::Instant::now();
            step(app.remote_tap(key));
            at.elapsed().as_micros()
        })
        .collect()
}

fn median(mut samples: Vec<u128>) -> u128 {
    samples.sort_unstable();
    samples[samples.len() / 2]
}

fn step_group_down(app: &mut crate::Headless) {
    step(app.remote_tap(RemoteKey::Down));
    step(app.run_for(Duration::from_millis(500)));
}

/// #495: in the player's channel list, a step through the groups column
/// moves its focus at once, as a step through the channels does; the
/// list of the group it rests on follows. With
/// `IPTV_CHANNEL_LIST_TIMING` set, prints the median time of a step in
/// each column (the timing is evidence, not a gate).
#[test]
fn group_steps_keep_up_with_the_keys() {
    let Some(home) = tv_isolated!() else { return };
    const GROUPS: usize = 40;
    let playlist = large_playlist(GROUPS, 300);
    let (mut fixture, lifetime, _) = tv_with(
        home,
        |_| {},
        |path, source| {
            let m3u = iptv_providers::m3u::parse_m3u(&playlist);
            crate::isolated::open_database(path)
                .unwrap()
                .replace_catalog(source, &m3u.groups, &m3u.channels.items, &[], &[])
                .unwrap();
        },
    );
    let app = &mut fixture.app;
    first_channel_fullscreen(app, &lifetime);
    step(app.remote_tap(RemoteKey::Left));
    step(app.wait_for("id:channel-list >> text:/Local A/"));
    let channels = time_taps(app, RemoteKey::Down, 20);
    step(app.remote_tap(RemoteKey::Left));
    step(app.wait_for("id:channel-list-groups >> text:Generated 00"));
    // From the list shown down to the generated groups, resting on each
    // (the tab marked selected is the list shown).
    for _ in 0..10 {
        if selected(app, "channel-list-groups >> role:tab[Generated 00]") {
            break;
        }
        step_group_down(app);
    }
    assert!(selected(
        app,
        "channel-list-groups >> role:tab[Generated 00]"
    ));
    let groups = time_taps(app, RemoteKey::Down, 20);
    // The list waits for the focus to rest (`GROUP_REST`), longer than
    // quick separate presses are apart.
    step(app.run_for(Duration::from_millis(150)));
    assert!(shows(app, "id:channel-list >> text:/Generated 00-000/"));
    assert!(!selected(
        app,
        "channel-list-groups >> role:tab[Generated 20]"
    ));
    // Every step moved the focus: resting, the list of the 20th group on
    // shows.
    step(app.run_for(Duration::from_millis(400)));
    step(app.wait_for("id:channel-list >> text:/Generated 20-000/"));
    assert!(selected(
        app,
        "channel-list-groups >> role:tab[Generated 20]"
    ));
    if std::env::var_os("IPTV_CHANNEL_LIST_TIMING").is_some() {
        eprintln!(
            "channel list step (median of 20, {GROUPS} groups x 300 channels): \
             channels {} us, groups {} us",
            median(channels),
            median(groups)
        );
    }
}

/// #556: in the guide, a step through the groups column moves its focus
/// at once and the guide shows the group it rests on; any other key acts
/// on the group the focus is on. With `IPTV_CHANNEL_LIST_TIMING` set,
/// prints the median time of a step (the timing is evidence, not a gate).
#[test]
fn guide_group_steps_keep_up_with_the_keys() {
    let Some(home) = tv_isolated!() else { return };
    // Exercise the key repeat on the cached guide while the startup refresh
    // is held. Publishing a new catalog would also rebuild the group rows.
    let opening = iptv_runtime::boundary_delay::hold_next("stored_opening", "guide_window");
    const GROUPS: usize = 40;
    let playlist = large_playlist(GROUPS, 300);
    let (mut fixture, lifetime, _) = tv_with(
        home,
        |_| {},
        |path, source| {
            let m3u = iptv_providers::m3u::parse_m3u(&playlist);
            crate::isolated::open_database(path)
                .unwrap()
                .replace_catalog(source, &m3u.groups, &m3u.channels.items, &[], &[])
                .unwrap();
        },
    );
    let app = &mut fixture.app;
    step(
        app.wait_outside("startup guide window held", Duration::from_secs(5), || {
            opening.is_entered()
        }),
    );
    hold(app, RemoteKey::Left, 600, true);
    step(app.wait_for("id:guide-groups >> text:Favorites"));
    // Down to the generated groups, resting on each.
    for _ in 0..10 {
        if selected(app, "guide-groups >> role:tab[Generated 00]") {
            break;
        }
        step_group_down(app);
    }
    step(app.wait_for("id:guide-ui >> text:/Generated 00-000/"));
    let groups = time_taps(app, RemoteKey::Down, 20);
    // The guide waits for the focus to rest (`GROUP_REST`), longer than
    // quick separate presses are apart: it still shows the first group, and
    // the focused tab is not marked selected (the list shown) yet.
    step(app.run_for(Duration::from_millis(150)));
    assert!(shows(app, "id:guide-ui >> text:/Generated 00-000/"));
    assert!(!selected(app, "guide-groups >> role:tab[Generated 20]"));
    // Every step moved the focus: resting, the guide shows the 20th group.
    step(app.run_for(Duration::from_millis(400)));
    step(app.wait_for("id:guide-ui >> text:/Generated 20-000/"));
    assert!(selected(app, "guide-groups >> role:tab[Generated 20]"));
    // Each step restarts the wait: 350 ms after the first of two steps 200
    // ms apart, the guide still shows the group it rested on.
    step(app.remote_tap(RemoteKey::Down));
    step(app.run_for(Duration::from_millis(200)));
    step(app.remote_tap(RemoteKey::Down));
    step(app.run_for(Duration::from_millis(150)));
    assert!(shows(app, "id:guide-ui >> text:/Generated 20-000/"));
    step(app.run_for(Duration::from_millis(400)));
    step(app.wait_for("id:guide-ui >> text:/Generated 22-000/"));
    // Quick steps, then Right and OK at once: the group the focus is on.
    for _ in 0..3 {
        step(app.remote_tap(RemoteKey::Down));
    }
    step(app.remote_tap(RemoteKey::Right));
    step(app.remote_tap(RemoteKey::Ok));
    plays(app, &lifetime, "http://example.test/g25/0", 1);
    // While a step waits, the list on screen keeps its place (the header
    // still shows its fourth channel); the group it rests on shows from its
    // top.
    let header = "id:guide-header-details";
    for _ in 0..3 {
        step(app.remote_tap(RemoteKey::Down));
    }
    step(app.wait_for(&format!("{header} >> text:/Generated 25-003/")));
    hold(app, RemoteKey::Left, 700, true);
    step(app.run_for(Duration::from_millis(500)));
    step(app.remote_tap(RemoteKey::Down));
    assert!(shows(app, &format!("{header} >> text:/Generated 25-003/")));
    step(app.run_for(Duration::from_millis(400)));
    step(app.wait_for(&format!("{header} >> text:/Generated 26-000/")));
    if std::env::var_os("IPTV_CHANNEL_LIST_TIMING").is_some() {
        eprintln!(
            "guide groups step (median of 20, {GROUPS} groups x 300 channels): {} us",
            median(groups)
        );
    }
}

/// #556: a tap on a groups entry shows the tapped group, and the group a step
/// still owes never replaces it once the wait would have ended. This pins the
/// visible outcome only: it stays green without `forgo_preview`, because the
/// step settles its owed list first and the tap then replaces it in the same
/// call. The order itself is pinned by the zero-check
/// `architecture::limits::guide_taps_order_forgo_and_step_in_one_place`.
#[test]
fn a_tap_on_a_group_shows_it_not_the_group_a_step_owes() {
    let Some(home) = tv_isolated!() else { return };
    let opening = iptv_runtime::boundary_delay::hold_next("stored_opening", "guide_window");
    let playlist = large_playlist(10, 20);
    let (mut fixture, _lifetime, _) = tv_with(
        home,
        |_| {},
        |path, source| {
            let m3u = iptv_providers::m3u::parse_m3u(&playlist);
            crate::isolated::open_database(path)
                .unwrap()
                .replace_catalog(source, &m3u.groups, &m3u.channels.items, &[], &[])
                .unwrap();
        },
    );
    let app = &mut fixture.app;
    step(
        app.wait_outside("startup guide window held", Duration::from_secs(5), || {
            opening.is_entered()
        }),
    );
    hold(app, RemoteKey::Left, 600, true);
    step(app.wait_for("id:guide-groups >> text:Favorites"));
    for _ in 0..10 {
        if selected(app, "guide-groups >> role:tab[Generated 00]") {
            break;
        }
        step_group_down(app);
    }
    step(app.wait_for("id:guide-ui >> text:/Generated 00-000/"));
    // A step to Generated 01 leaves its list owed: the guide still shows 00.
    step(app.remote_tap(RemoteKey::Down));
    assert!(shows(app, "id:guide-ui >> text:/Generated 00-000/"));
    assert!(!selected(app, "guide-groups >> role:tab[Generated 01]"));
    // A tap on Generated 05 shows that group, not the owed one.
    step(app.press("id:guide-groups >> role:tab[Generated 05]"));
    step(app.wait_for("id:guide-ui >> text:/Generated 05-000/"));
    assert!(selected(app, "guide-groups >> role:tab[Generated 05]"));
    // Past the wait the owed step would have fired in, Generated 05 stays.
    step(app.run_for(Duration::from_millis(600)));
    assert!(shows(app, "id:guide-ui >> text:/Generated 05-000/"));
    assert!(!selected(app, "guide-groups >> role:tab[Generated 01]"));
}

/// #556: a key the player takes first (a zap here) right after a step
/// through the guide's groups acts on the group the focus is on, not on
/// the list the guide still shows.
#[test]
fn a_zap_during_a_group_step_stays_in_the_focused_group() {
    let Some(home) = tv_isolated!() else { return };
    let playlist = large_playlist(3, 10);
    let (mut fixture, lifetime, _) = tv_with(
        home,
        |_| {},
        |path, source| {
            let m3u = iptv_providers::m3u::parse_m3u(&playlist);
            crate::isolated::open_database(path)
                .unwrap()
                .replace_catalog(source, &m3u.groups, &m3u.channels.items, &[], &[])
                .unwrap();
        },
    );
    let app = &mut fixture.app;
    hold(app, RemoteKey::Left, 600, true);
    step(app.wait_for("id:guide-groups >> text:Favorites"));
    for _ in 0..10 {
        if selected(app, "guide-groups >> role:tab[Generated 00]") {
            break;
        }
        step_group_down(app);
    }
    assert!(selected(app, "guide-groups >> role:tab[Generated 00]"));
    // Down, then at once a zap: Generated 01's list, not Generated 00's.
    step(app.remote_tap(RemoteKey::Down));
    step(app.remote_tap(RemoteKey::ChannelDown));
    let recorded = lifetime.run_until(app, "a zap", Duration::from_secs(10), |l| {
        source(l).is_some()
    });
    let zapped = source(&recorded).unwrap();
    assert!(zapped.starts_with("http://example.test/g1/"), "{zapped}");
}

/// Past the hold timer of a press with source timestamps at the default
/// threshold: the repeat-less fallback (`iptv_nav::NO_REPEAT_HOLD_FALLBACK_MS`).
const PAST_TIMED_FALLBACK: Duration =
    Duration::from_millis(400 + iptv_nav::NO_REPEAT_HOLD_FALLBACK_MS + 50);

/// #457: source timestamps, timer/release races, cancellation, surface change,
/// and focus loss on Android remote key phases.
#[test]
fn source_timestamps_and_cancellation_prevent_late_taps_from_becoming_holds() {
    let Some(home) = tv_isolated!() else { return };
    let (mut fixture, lifetime, _) = tv(home, |_| {});
    let app = &mut fixture.app;

    // Start fullscreen playback of Local A.
    first_channel_fullscreen(app, &lifetime);

    // Helper: open play bar and focus the Multiview control.
    let focus_multiview = |app: &mut crate::headless::Headless| {
        step(app.remote_tap(RemoteKey::Menu));
        step(app.wait_for("id:play-bar-layer"));
        for _ in 0..8 {
            if selected(app, "play-bar-multiview") {
                return;
            }
            step(app.remote_tap(RemoteKey::Right));
        }
        panic!("could not reach play-bar-multiview");
    };

    // 1. A 1 ms tap whose Down and Up arrive >400 ms apart on the app clock
    //    must still classify as Short (Select -> Multiview), not Long (ShowControls).
    focus_multiview(app);
    let timer_longs_before = logged("iptv long press by timer:");
    let multiview_opens_before = logged("iptv multiview: open");
    step(app.remote_phase_timed(RemoteKey::Ok, KeyPhase::Down, 500));
    step(app.run_for(Duration::from_millis(390)));
    step(app.queue_remote_phase_timed(RemoteKey::Ok, KeyPhase::Up, 501));
    step(app.run_for(Duration::from_millis(20)));
    assert_eq!(logged("iptv multiview: open"), multiview_opens_before + 1);
    assert_eq!(logged("iptv long press by timer:"), timer_longs_before);
    // Close the multiview channel picker, then exit multiview back to fullscreen.
    step(app.back());
    step(app.back());
    assert_eq!(logged("iptv multiview: leaving"), 1);
    if shows(app, "id:play-bar-layer") {
        step(app.back());
        step(app.wait_for_gone("id:play-bar-layer", Duration::from_secs(2)));
    }

    // 2. The fallback timer racing a queued 1 ms release right at its
    //    boundary (with source timestamps, the threshold plus
    //    `iptv_nav::NO_REPEAT_HOLD_FALLBACK_MS`).
    focus_multiview(app);
    step(app.remote_phase_timed(RemoteKey::Ok, KeyPhase::Down, 2_000));
    step(app.run_for(Duration::from_millis(
        400 + iptv_nav::NO_REPEAT_HOLD_FALLBACK_MS - 1,
    )));
    step(app.queue_remote_phase_timed(RemoteKey::Ok, KeyPhase::Up, 2_001));
    step(app.run_for(Duration::from_millis(50)));
    assert_eq!(logged("iptv multiview: open"), multiview_opens_before + 2);
    assert_eq!(logged("iptv long press by timer:"), timer_longs_before);
    step(app.back());
    step(app.back());
    assert_eq!(logged("iptv multiview: leaving"), 2);
    if shows(app, "id:play-bar-layer") {
        step(app.back());
        step(app.wait_for_gone("id:play-bar-layer", Duration::from_secs(2)));
    }

    // 3. A real non-repeating hold fires before release via the fallback
    //    timer (a press with source timestamps waits for a repeat first).
    assert!(!shows(app, "id:play-bar-layer"));
    step(app.remote_phase_timed(RemoteKey::Ok, KeyPhase::Down, 3_000));
    step(app.run_for(PAST_TIMED_FALLBACK));
    assert!(
        shows(app, "id:play-bar-layer"),
        "real non-repeating hold must fire before release"
    );
    assert_eq!(logged("iptv long press by timer:"), timer_longs_before + 1);
    step(app.remote_phase_timed(RemoteKey::Ok, KeyPhase::Up, 3_600));
    step(app.back());
    step(app.wait_for_gone("id:play-bar-layer", Duration::from_secs(2)));

    // 4. Leaving Active (window focus loss / system overlay, #4271/#4296)
    //    invalidates the pending hold without synthesizing a tap, and a
    //    subsequent press of the same key works normally once Active returns.
    step(app.remote_phase_timed(RemoteKey::Ok, KeyPhase::Down, 4_000));
    step(app.run_for(Duration::from_millis(100)));
    step(app.set_environment("window focus lost", |e| {
        e.lifecycle = nsh_core::platform::Lifecycle::Inactive;
    }));
    step(app.run_for(PAST_TIMED_FALLBACK));
    assert!(
        !shows(app, "id:play-bar-layer"),
        "leaving Active must not synthesize a tap or fire a hold"
    );
    step(app.set_environment("window focus regained", |e| {
        e.lifecycle = nsh_core::platform::Lifecycle::Active;
    }));
    step(app.remote_phase_timed(RemoteKey::Ok, KeyPhase::Down, 5_000));
    step(app.remote_phase_timed(RemoteKey::Ok, KeyPhase::Up, 5_050));
    assert!(
        shows(app, "id:play-bar-layer"),
        "a fresh press of the same key after returning to Active acts normally"
    );
    step(app.back());
    step(app.wait_for_gone("id:play-bar-layer", Duration::from_secs(2)));

    // 5. Cancellation when the input surface changes while a hold is pending.
    step(app.remote_phase_timed(RemoteKey::Ok, KeyPhase::Down, 6_000));
    step(app.run_for(Duration::from_millis(100)));
    // Opening the play bar via touch/Menu changes the surface from Video to Strip.
    step(app.remote_tap(RemoteKey::Menu));
    step(app.wait_for("id:play-bar-layer"));
    let timer_longs_mid = logged("iptv long press by timer:");
    step(app.run_for(PAST_TIMED_FALLBACK));
    assert_eq!(
        logged("iptv long press by timer:"),
        timer_longs_mid,
        "surface change drops the pending hold"
    );
    step(app.remote_phase_timed(RemoteKey::Ok, KeyPhase::Up, 6_600));
    step(app.back());
    step(app.wait_for_gone("id:play-bar-layer", Duration::from_secs(2)));

    // 7. Focus loss while a hold decision is pending clears the hold and its timer.
    step(app.remote_phase_timed(RemoteKey::Ok, KeyPhase::Down, 7_000));
    step(app.run_for(Duration::from_millis(100)));
    step(app.remote_blur());
    step(app.run_for(PAST_TIMED_FALLBACK));
    assert!(
        !shows(app, "id:play-bar-layer"),
        "focus loss must cancel a pending hold without synthesizing a tap"
    );
}

/// How OK presses on the video and its controls were decided so far:
/// releases that acted (taps), holds the timer decided, holds an
/// auto-repeat decided.
fn ok_decisions() -> (usize, usize, usize) {
    (
        logged("iptv key=ok phase=Up"),
        logged("iptv long press by timer:"),
        logged("iptv key=ok phase=Repeat ctx=Player action=Some(ShowRecent)"),
    )
}

/// Closes the play bar a press opened, back to the video alone.
fn close_play_bar(app: &mut crate::headless::Headless) {
    step(app.back());
    step(app.wait_for_gone("id:play-bar-layer", Duration::from_secs(2)));
}

/// #457: with source timestamps a hold is decided by the first auto-repeat;
/// the hold timer is a later fallback for remotes that never repeat. Each
/// release here is delivered only after the app's clock passed the
/// threshold and every timer due by then ran (the release stalled upstream
/// of the app), so nothing can drain it before the timer.
#[test]
fn a_timed_hold_waits_for_a_repeat_and_a_late_tap_stays_a_tap() {
    let Some(home) = tv_isolated!() else { return };
    let (mut fixture, lifetime, _) = tv(home, |_| {});
    let app = &mut fixture.app;
    first_channel_fullscreen(app, &lifetime);
    assert!(!shows(app, "id:play-bar-layer"));

    // 1. A 1 ms tap whose release arrives 450 ms after its press, with no
    //    repeat between: the app's clock passes the threshold (where an
    //    untimed press's timer is due, step 4) and every timer due by then
    //    runs, yet nothing decides the press; the release is the tap (OK
    //    opens the play bar).
    let before = ok_decisions();
    step(app.remote_phase_timed(RemoteKey::Ok, KeyPhase::Down, 10_000));
    step(app.run_for(Duration::from_millis(450)));
    assert!(
        !shows(app, "id:play-bar-layer"),
        "the hold timer must not decide a timed press at the threshold"
    );
    assert_eq!(ok_decisions(), before);
    step(app.remote_phase_timed(RemoteKey::Ok, KeyPhase::Up, 10_001));
    assert!(shows(app, "id:play-bar-layer"), "the late release is a tap");
    assert_eq!(ok_decisions(), (before.0 + 1, before.1, before.2));
    step(app.run_for(PAST_TIMED_FALLBACK));
    assert_eq!(ok_decisions(), (before.0 + 1, before.1, before.2));
    close_play_bar(app);

    // 2. A real hold: its first repeat at the threshold decides it, once;
    //    the repeats after it, the fallback timer and the release add
    //    nothing.
    let before = ok_decisions();
    step(app.remote_phase_timed(RemoteKey::Ok, KeyPhase::Down, 20_000));
    step(app.run_for(Duration::from_millis(400)));
    assert!(!shows(app, "id:play-bar-layer"));
    step(app.remote_phase_timed(RemoteKey::Ok, KeyPhase::Repeat, 20_400));
    assert!(
        shows(app, "id:play-bar-layer"),
        "the first repeat is the hold"
    );
    assert_eq!(ok_decisions(), (before.0, before.1, before.2 + 1));
    let mut held = 400;
    while held < 400 + iptv_nav::NO_REPEAT_HOLD_FALLBACK_MS + 100 {
        step(app.run_for(Duration::from_millis(50)));
        held += 50;
        step(app.remote_phase_timed(RemoteKey::Ok, KeyPhase::Repeat, 20_000 + held));
    }
    step(app.remote_phase_timed(RemoteKey::Ok, KeyPhase::Up, 20_000 + held));
    assert_eq!(ok_decisions(), (before.0, before.1, before.2 + 1));
    assert!(shows(app, "id:play-bar-layer"));
    close_play_bar(app);

    // 3. A remote that never repeats: no hold at the threshold, the
    //    fallback timer decides it while the key is still down.
    let before = ok_decisions();
    step(app.remote_phase_timed(RemoteKey::Ok, KeyPhase::Down, 30_000));
    step(app.run_for(Duration::from_millis(450)));
    assert!(!shows(app, "id:play-bar-layer"));
    assert_eq!(ok_decisions(), before);
    step(app.run_for(PAST_TIMED_FALLBACK - Duration::from_millis(450)));
    assert!(
        shows(app, "id:play-bar-layer"),
        "the fallback decides the hold"
    );
    assert_eq!(ok_decisions(), (before.0, before.1 + 1, before.2));
    step(app.remote_phase_timed(RemoteKey::Ok, KeyPhase::Up, 31_200));
    assert_eq!(ok_decisions(), (before.0, before.1 + 1, before.2));
    close_play_bar(app);

    // 4. Without source timestamps nothing changed: the timer decides the
    //    hold at the threshold, and the late release does nothing more.
    let before = ok_decisions();
    step(app.remote_phase(RemoteKey::Ok, KeyPhase::Down));
    step(app.run_for(Duration::from_millis(399)));
    assert!(!shows(app, "id:play-bar-layer"));
    step(app.run_for(Duration::from_millis(51)));
    assert!(shows(app, "id:play-bar-layer"), "untimed: timer at 400 ms");
    assert_eq!(ok_decisions(), (before.0, before.1 + 1, before.2));
    step(app.remote_phase(RemoteKey::Ok, KeyPhase::Up));
    assert_eq!(ok_decisions(), (before.0, before.1 + 1, before.2));
    close_play_bar(app);
}

/// #457: Menu's repeats are dropped (they would toggle what its press
/// opened), except while a press with the user's long binding waits: with
/// source timestamps its first repeat decides the hold, not the late
/// fallback timer, and a tap still opens the play bar.
#[test]
fn a_custom_long_menu_is_decided_by_its_first_repeat() {
    let Some(home) = tv_isolated!() else { return };
    let (mut fixture, lifetime, _) = tv(home, |settings| {
        settings
            .set(
                keys::KEY_OVERRIDES.as_str(),
                Value::KeyBindings(vec![KeyBinding::new(
                    Some("player"),
                    "menu",
                    PressKind::Long,
                    "show_channels",
                )]),
            )
            .unwrap();
    });
    let app = &mut fixture.app;
    first_channel_fullscreen(app, &lifetime);
    let timer_longs = logged("iptv long press by timer:");
    let channels = "key=menu phase=Repeat ctx=Player action=Some(ShowChannels)";

    step(app.remote_phase_timed(RemoteKey::Menu, KeyPhase::Down, 1_000));
    step(app.run_for(Duration::from_millis(400)));
    assert!(!list_open(app));
    step(app.remote_phase_timed(RemoteKey::Menu, KeyPhase::Repeat, 1_400));
    assert_eq!(logged(channels), 1, "the first repeat is the hold");
    assert!(list_open(app), "the list over the video");
    let mut held = 400;
    while held < 400 + iptv_nav::NO_REPEAT_HOLD_FALLBACK_MS + 100 {
        step(app.run_for(Duration::from_millis(50)));
        held += 50;
        step(app.remote_phase_timed(RemoteKey::Menu, KeyPhase::Repeat, 1_000 + held));
    }
    step(app.remote_phase_timed(RemoteKey::Menu, KeyPhase::Up, 1_000 + held));
    assert_eq!(logged(channels), 1);
    assert_eq!(logged("iptv long press by timer:"), timer_longs);
    assert!(list_open(app), "later repeats do not toggle the list");
    assert!(!shows(app, "id:play-bar-layer"));
}

/// #457: auto-repeat near a user-configured non-default long-press threshold
/// decides Long from source timestamps rather than the default 400 ms.
#[test]
fn repeat_near_non_default_long_press_threshold_uses_source_timestamps() {
    let Some(home) = tv_isolated!() else { return };
    let (mut fixture, lifetime, _) = tv(home, |settings| {
        settings
            .set("remote.long_press", Value::ms(600))
            .expect("custom long-press threshold");
    });
    let app = &mut fixture.app;

    first_channel_fullscreen(app, &lifetime);
    assert!(!shows(app, "id:play-bar-layer"));

    step(app.remote_phase_timed(RemoteKey::Ok, KeyPhase::Down, 1_000));
    // Past the default 400 ms, but 1 ms before the configured 600 ms threshold.
    step(app.run_for(Duration::from_millis(450)));
    step(app.remote_phase_timed(RemoteKey::Ok, KeyPhase::Repeat, 1_599));
    assert!(
        !shows(app, "id:play-bar-layer"),
        "repeat at 599 ms must not fire before the 600 ms threshold"
    );
    // Repeat at 600 ms commits Long on its own.
    step(app.remote_phase_timed(RemoteKey::Ok, KeyPhase::Repeat, 1_600));
    assert!(
        shows(app, "id:play-bar-layer"),
        "repeat at 600 ms must commit Long"
    );
    // Later release does nothing extra.
    step(app.remote_phase_timed(RemoteKey::Ok, KeyPhase::Up, 1_700));
    assert!(shows(app, "id:play-bar-layer"));
    close_play_bar(app);

    // A 1 ms tap released after the app's clock passed the configured
    // threshold, with no repeat: a tap, not a hold.
    let before = ok_decisions();
    step(app.remote_phase_timed(RemoteKey::Ok, KeyPhase::Down, 5_000));
    step(app.run_for(Duration::from_millis(650)));
    assert!(!shows(app, "id:play-bar-layer"));
    assert_eq!(ok_decisions(), before);
    step(app.remote_phase_timed(RemoteKey::Ok, KeyPhase::Up, 5_001));
    assert!(shows(app, "id:play-bar-layer"), "the late release is a tap");
    assert_eq!(ok_decisions(), (before.0 + 1, before.1, before.2));
    close_play_bar(app);

    // No repeats: the fallback timer, the fallback delay past the
    // configured threshold.
    let fallback = 600 + iptv_nav::NO_REPEAT_HOLD_FALLBACK_MS;
    let before = ok_decisions();
    step(app.remote_phase_timed(RemoteKey::Ok, KeyPhase::Down, 9_000));
    step(app.run_for(Duration::from_millis(fallback - 10)));
    assert!(!shows(app, "id:play-bar-layer"));
    step(app.run_for(Duration::from_millis(60)));
    assert!(
        shows(app, "id:play-bar-layer"),
        "the fallback decides the hold"
    );
    assert_eq!(ok_decisions(), (before.0, before.1 + 1, before.2));
    step(app.remote_phase_timed(RemoteKey::Ok, KeyPhase::Up, 9_000 + fallback + 100));
    assert_eq!(ok_decisions(), (before.0, before.1 + 1, before.2));
}

/// #648: Up/Down, CH+/CH−, and Page Up/Page Down step to the next (+1) and
/// previous (−1) channel in fullscreen and Controls, while Guide and the
/// channel list keep Up moving to the row above, and wrap/skip of blocked
/// channels is preserved in the new direction.
#[test]
fn channel_up_and_down_step_next_and_previous_across_surfaces_and_wrap_skipping_blocked() {
    let Some(home) = tv_isolated!() else { return };
    let (mut fixture, lifetime, player) = tv_with(
        home,
        |_| {},
        |path, source| {
            let mut m3u = String::from(
                "#EXTM3U\n\
                 #EXTINF:-1 tvg-id=\"a\" group-title=\"News\",Local A\n\
                 http://example.test/a\n",
            );
            for i in 2..=8 {
                m3u.push_str(&format!(
                    "#EXTINF:-1 tvg-id=\"ch{i}\" group-title=\"News\",Ch {i}\n\
                     http://example.test/ch{i}\n"
                ));
            }
            let parsed = iptv_providers::m3u::parse_m3u(&m3u);
            let mut store = crate::isolated::open_database(path).unwrap();
            store
                .replace_catalog(source, &parsed.groups, &parsed.channels.items, &[], &[])
                .unwrap();
            // Block Ch 8 so wrap skips it in both directions.
            store
                .set_guide_block(
                    source,
                    iptv_core::organization::BlockKind::Channel,
                    parsed.channels.items[7].id.as_str(),
                    true,
                )
                .unwrap();
        },
    );
    let app = &mut fixture.app;
    let focused_color = nsh_core::Color((iptv_app::theme::FOCUSED_TEXT << 8) | 0xff);

    // Guide: move to the 6th row (Ch 6); Up highlights the 5th (Ch 5) without
    // tuning.
    for _ in 0..5 {
        step(app.remote_tap(RemoteKey::Down));
    }
    step(app.wait_for("id:guide-header-details >> text:Ch 6"));
    step(app.remote_tap(RemoteKey::Up));
    step(app.wait_for("id:guide-header-details >> text:Ch 5"));
    assert_eq!(
        iptv_app::player_opens(0),
        0,
        "browsing the guide never tunes"
    );

    // Return to Ch 6 and tune fullscreen (first OK previews, second enters
    // fullscreen).
    step(app.remote_tap(RemoteKey::Down));
    step(app.remote_tap(RemoteKey::Ok));
    let mut opens = 1;
    plays(app, &lifetime, "http://example.test/ch6", opens);
    step(app.remote_tap(RemoteKey::Ok));
    step(app.wait_for("id:player-banner >> text:/Ch 6/"));

    // Channel list over video: from the 6th row, Up highlights the 5th without
    // tuning.
    let row5 = "id:channel-list >> role:row >> text:5  Ch 5";
    let row6 = "id:channel-list >> role:row >> text:6  Ch 6";
    step(app.remote_tap(RemoteKey::Left));
    assert_eq!(
        app.screen().span_style(row6).unwrap().color,
        focused_color,
        "channel list opens on the 6th row"
    );
    step(app.remote_tap(RemoteKey::Up));
    assert_eq!(
        app.screen().span_style(row5).unwrap().color,
        focused_color,
        "Up in the channel list highlights the 5th row"
    );
    assert_eq!(
        iptv_app::player_opens(0),
        opens,
        "browsing the channel list never tunes"
    );
    step(app.back());
    assert!(!list_open(app), "Back closes the channel list");

    // Fullscreen: Up/Down, CH+/CH−, and PageUp/PageDown all step +1 / −1.
    for (up, down) in [
        (RemoteKey::Up, RemoteKey::Down),
        (RemoteKey::ChannelUp, RemoteKey::ChannelDown),
    ] {
        step(app.remote_tap(up));
        opens += 1;
        plays(app, &lifetime, "http://example.test/ch7", opens);
        step(app.remote_tap(down));
        opens += 1;
        plays(app, &lifetime, "http://example.test/ch6", opens);
    }
    step(app.raw_key_tap("PageUp"));
    opens += 1;
    plays(app, &lifetime, "http://example.test/ch7", opens);
    step(app.raw_key_tap("PageDown"));
    opens += 1;
    plays(app, &lifetime, "http://example.test/ch6", opens);

    // Controls (play bar open): CH+/CH− and PageUp/PageDown step +1 / −1.
    step(app.remote_tap(RemoteKey::Menu));
    step(app.wait_for("id:play-bar-layer"));
    step(app.remote_tap(RemoteKey::ChannelUp));
    opens += 1;
    plays(app, &lifetime, "http://example.test/ch7", opens);
    step(app.remote_tap(RemoteKey::ChannelDown));
    opens += 1;
    plays(app, &lifetime, "http://example.test/ch6", opens);
    step(app.raw_key_tap("PageUp"));
    opens += 1;
    plays(app, &lifetime, "http://example.test/ch7", opens);
    step(app.raw_key_tap("PageDown"));
    opens += 1;
    plays(app, &lifetime, "http://example.test/ch6", opens);
    assert!(
        shows(app, "id:play-bar-layer"),
        "play bar stays open across zaps"
    );
    step(app.back());
    step(app.wait_for_gone("id:play-bar-layer", Duration::from_secs(2)));

    // Wrap and skip of blocked Ch 8 in both directions:
    // Ch 6 -> Up -> Ch 7 -> Up -> skips blocked Ch 8 -> Ch 1 -> Down -> Ch 7.
    step(app.remote_tap(RemoteKey::Up));
    opens += 1;
    plays(app, &lifetime, "http://example.test/ch7", opens);
    step(app.remote_tap(RemoteKey::Up));
    opens += 1;
    plays(app, &lifetime, "http://example.test/a", opens);
    step(app.remote_tap(RemoteKey::Down));
    opens += 1;
    plays(app, &lifetime, "http://example.test/ch7", opens);

    persistent(app, &lifetime, player);
}

/// #648: a custom remap bound to `channel_up` follows +1, a stored remap with
/// the legacy `previous_channel` token still loads as `LastChannel`, and
/// `remote.player_up_down = channel_list` still opens the channel list.
#[test]
fn custom_remaps_and_player_up_down_channel_list_follow_channel_up_direction() {
    let Some(home) = tv_isolated!() else { return };
    let (mut fixture, lifetime, player) = tv(home, |settings| {
        settings
            .set("remote.player_up_down", Value::Enum("channel_list".into()))
            .unwrap();
        settings
            .set(
                keys::KEY_OVERRIDES.as_str(),
                Value::KeyBindings(vec![
                    KeyBinding::new(Some("player"), "green", PressKind::Short, "channel_up"),
                    KeyBinding::new(
                        Some("player"),
                        "yellow",
                        PressKind::Short,
                        "previous_channel",
                    ),
                ]),
            )
            .unwrap();
    });
    let app = &mut fixture.app;
    first_channel_fullscreen(app, &lifetime);

    // Custom remap bound to `channel_up` steps +1 (Local A -> Local B).
    step(app.remote_tap(RemoteKey::Green));
    plays(app, &lifetime, "http://example.test/b", 2);

    // Stored remap with legacy `previous_channel` loads as LastChannel
    // (Local B -> Local A).
    step(app.remote_tap(RemoteKey::Yellow));
    plays(app, &lifetime, "http://example.test/a", 3);

    // `remote.player_up_down = channel_list` opens the list on Up and Down
    // instead of zapping.
    step(app.remote_tap(RemoteKey::Up));
    assert!(list_open(app), "Up opens the channel list");
    step(app.back());
    assert!(!list_open(app));
    step(app.remote_tap(RemoteKey::Down));
    assert!(list_open(app), "Down opens the channel list");
    step(app.back());
    assert!(!list_open(app));
    assert_eq!(iptv_app::player_opens(0), 3, "neither Up nor Down zapped");

    persistent(app, &lifetime, player);
}
