//! Synthetic credentials exercise the real PIN modal, remote input and gates.
use crate::AppHeadlessExt;
use crate::{
    headless::Headless,
    personalization::{self, step},
};
use iptv_settings::{Settings, Value};
use std::time::Duration;

fn digits(app: &mut Headless, pin: &str) {
    for digit in pin.chars() {
        step(app.press_key(&digit.to_string()));
    }
}
/// Enters `pin` on the on-screen keypad with arrows and OK alone, from
/// the first key, then presses its Continue the same way. The keypad is
/// 1 2 3 / 4 5 6 / 7 8 9 / Delete 0 Continue.
fn keypad(app: &mut Headless, pin: &str) {
    let mut at = 0_usize;
    let mut go = |app: &mut Headless, to: usize| {
        while at / 3 != to / 3 {
            let down = at / 3 < to / 3;
            step(app.press_key(if down { "down" } else { "up" }));
            at = if down { at + 3 } else { at - 3 };
        }
        while at != to {
            let right = at < to;
            step(app.press_key(if right { "right" } else { "left" }));
            at = if right { at + 1 } else { at - 1 };
        }
        step(app.press_key("enter"));
    };
    for digit in pin.bytes() {
        let digit = usize::from(digit - b'0');
        go(app, if digit == 0 { 10 } else { digit - 1 });
    }
    let masked = "\u{2022}".repeat(pin.len());
    step(app.wait_for(&format!("id:parental-layer >> text:{masked}")));
    go(app, 11);
}
fn continue_entry(app: &mut Headless) {
    step(app.press("id:parental-layer >> text:Continue"));
}
fn wait(app: &mut Headless, text: &str) {
    step(app.wait_for_within(
        &format!("id:parental-layer >> text:{text}"),
        Duration::from_secs(20),
    ));
}
fn settings_menu(app: &mut Headless) {
    crate::personalization::open_program_menu(app);
    step(app.wait_for("id:menu-panel"));
    step(app.press("id:menu-panel >> text:Settings"));
}

#[test]
fn display_names_can_be_edited_while_settings_are_locked() {
    const EDITOR: &str = "id:organization-name-sheet";
    let Some(home) = isolated!() else { return };
    let mut settings = Settings::new();
    settings
        .set(
            "parental.require_pin_for",
            Value::choice("blocked_content_and_settings"),
        )
        .unwrap();
    let mut fixture = personalization::launch_prepared(
        home,
        settings,
        |path, _| {
            crate::isolated::open_database(path)
                .unwrap()
                .set_parental_credential(&iptv_store_sqlite::parental::ParentalCredential {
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
        |_| {},
        |_| {},
    );
    let app = &mut fixture.app;
    step(app.set_environment("desktop", |env| {
        env.os = nsh_core::platform::Os::Linux;
        env.idiom = nsh_core::platform::Idiom::Desktop;
    }));
    step(app.open_guide_groups());
    step(app.right_click("id:guide-groups >> text:News"));
    step(app.press("id:menu-panel >> role:menuitem[Rename group name]"));
    step(app.wait_for("id:organization-name-sheet >> text:News"));
    step(app.press("id:organization-name-sheet >> text:Cancel"));
    step(app.wait_for_gone(EDITOR, Duration::from_secs(5)));
    step(app.press_key("right"));

    step(app.press_key("m"));
    step(app.press("id:menu-panel >> role:menuitem[Rename channel name]"));
    let field = "id:organization-name-sheet >> text:Local A";
    step(app.wait_for(field));
    step(app.clear(field));
    step(app.type_text(
        "id:organization-name-sheet >> text:Empty restores the provider name",
        "Generated renamed channel",
    ));
    step(app.press("id:organization-name-sheet >> text:Done"));
    step(app.wait_for_gone(EDITOR, Duration::from_secs(5)));
    step(app.wait_for("id:guide-header-details >> text:Generated renamed channel"));

    step(app.press_remote(nsh_tv::RemoteKey::Search));
    let search = "id:search-field";
    let result = "id:search-screen >> role:button[/Generated renamed channel/]";
    step(app.type_text(search, "Local A"));
    step(app.run_until(
        "provider-name search finds the renamed row",
        Duration::from_secs(1),
        |screen| screen.matches(result).unwrap(),
    ));
    step(app.clear(search));
    step(app.wait_for_gone(result, Duration::from_secs(5)));
    step(app.type_text(search, "Generated renamed channel"));
    step(app.run_until(
        "custom-name search finds the renamed row",
        Duration::from_secs(1),
        |screen| screen.matches(result).unwrap(),
    ));

    step(app.press("id:search-screen >> role:button[Close]"));
    step(app.wait_for_gone("id:search-screen", Duration::from_secs(5)));
    step(app.press_key("m"));
    step(app.press("id:menu-panel >> role:menuitem[Rename channel name]"));
    step(app.clear("id:organization-name-sheet >> text:Generated renamed channel"));
    step(app.submit("id:organization-name-sheet >> text:Empty restores the provider name"));
    step(app.wait_for_gone(EDITOR, Duration::from_secs(5)));
    step(app.wait_for("id:guide-header-details >> text:Local A"));

    step(app.press_key("m"));
    step(app.press("id:menu-panel >> role:menuitem[Channel options…]"));
    step(app.press("text:Rename"));
    step(app.wait_for("id:organization-name-sheet >> text:Local A"));
    step(app.press("id:organization-name-sheet >> text:Cancel"));
    step(app.wait_for_gone(EDITOR, Duration::from_secs(5)));
    step(app.back());
    step(app.press("id:organization-screen >> text:Close"));
    step(app.wait_for_gone("id:organization-screen", Duration::from_secs(5)));

    settings_menu(app);
    wait(app, "Enter parental PIN");
}

fn unlock_settings(app: &mut Headless, pin: &str) {
    digits(app, pin);
    continue_entry(app);
    wait_for_unlock(app);
}

// Let the store worker finish verifying the PIN before waiting on the destination.
pub(super) fn wait_for_unlock(app: &mut Headless) {
    step(app.wait_for_gone("id:parental-card", Duration::from_secs(20)));
}

#[test]
fn aggregate_playlist_reorder_requires_the_settings_pin() {
    use iptv_store_sqlite::parental::ParentalCredential;

    let Some(home) = isolated!() else { return };
    let mut settings = Settings::new();
    settings
        .set(
            "parental.require_pin_for",
            Value::choice("blocked_content_and_settings"),
        )
        .unwrap();
    let dir = home.data_dir();
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("settings.json"), settings.to_json_string()).unwrap();
    let playlist = home.path().join("synthetic.m3u");
    std::fs::write(&playlist, personalization::M3U).unwrap();
    let mut store = crate::isolated::open_database(dir.join("iptv.sqlite")).unwrap();
    let parsed = iptv_providers::m3u::parse_m3u(personalization::M3U);
    for name in ["First playlist", "Second playlist"] {
        let source = store
            .add_source(&iptv_providers::model::Source {
                name: name.to_owned(),
                config: iptv_providers::model::SourceConfig::M3u(
                    iptv_providers::model::M3uSourceConfig {
                        location: iptv_providers::SecretUrl::new(playlist.to_string_lossy()),
                        user_agent: None,
                        referrer: None,
                        origin: None,
                    },
                ),
            })
            .unwrap();
        store
            .set_source_policy(
                source,
                iptv_store_sqlite::SourcePolicy {
                    refresh_on_start: false,
                    ..Default::default()
                },
            )
            .unwrap();
        store
            .replace_catalog(source, &parsed.groups, &parsed.channels.items, &[], &[])
            .unwrap();
    }
    store.set_all_playlists(true).unwrap();
    store
        .set_parental_credential(&ParentalCredential {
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
    drop(store);
    let mut app = Headless::start_controlled(nsh_engine::EngineConfig {
        viewport: nsh_core::Size::new(nsh_core::prelude::px(1920.0), nsh_core::prelude::px(1080.0)),
        ..nsh_engine::EngineConfig::new(nsh_core::element::Root::of::<iptv_app::App>())
    })
    .unwrap();
    step(app.wait_for("id:guide-header-details >> text:First playlist · News"));
    let app = &mut app;
    step(app.open_guide_groups());
    let all_playlists = "id:guide-groups >> role:tab[All playlists]";
    let first = "id:menu-panel >> role:checkbox[First playlist]";
    step(app.long_press(all_playlists));
    step(app.wait_for(first));
    step(app.press(first));
    wait(app, "Enter parental PIN");
    step(app.press("id:parental-cancel"));
    step(app.wait_for_gone("text:Enter parental PIN", Duration::from_secs(5)));
    assert_eq!(
        app.screen().accessibility_state(first).unwrap().checked,
        Some(nsh_core::Checked::True),
        "cancelling the PIN keeps the original checkbox value",
    );
    step(app.back());
    step(app.wait_for_gone(first, Duration::from_secs(5)));

    let reorder = |app: &mut Headless| {
        step(app.long_press("id:guide-groups >> role:tab[All playlists]"));
        step(app.press("id:menu-panel >> text:Reorder playlists"));
        wait(app, "Enter parental PIN");
        assert!(!app.screen().matches("id:organization-screen").unwrap());
    };

    reorder(app);
    step(app.back());
    step(app.wait_for_gone("text:Enter parental PIN", Duration::from_secs(5)));
    assert!(!app.screen().matches("id:organization-screen").unwrap());

    reorder(app);
    unlock_settings(app, "2468");
    step(app.wait_for("id:organization-screen >> text:Reorder playlists"));
}

#[test]
fn an_open_playlist_menu_checks_the_settings_pin_again_before_changing_policy() {
    use nsh_core::{EventKind, EventPayload};

    let Some(home) = isolated!() else { return };
    let mut settings = Settings::new();
    settings
        .set(
            "parental.require_pin_for",
            Value::choice("blocked_content_and_settings"),
        )
        .unwrap();
    let fixture = personalization::launch_prepared(
        home,
        settings,
        |path, _| {
            crate::isolated::open_database(path)
                .unwrap()
                .set_parental_credential(&iptv_store_sqlite::parental::ParentalCredential {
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
        |_| {},
        |_| {},
    );
    let (mut app, path, source) = (fixture.app, fixture.path, fixture.source);
    step(app.open_guide_groups());
    step(app.press("id:navigation-rail >> label:Settings"));
    wait(&mut app, "Enter parental PIN");
    unlock_settings(&mut app, "2468");
    step(app.wait_for("id:settings-screen"));
    step(app.open_settings_playlists());
    step(
        app.press("id:settings-content >> role:button[More options for Synthetic personalization]"),
    );

    let refresh = "id:playlist-menu-panel >> text:Automatic refresh: Off";
    step(app.wait_for(refresh));
    let player = app
        .screen()
        .layout_nodes()
        .into_iter()
        .find(|node| node.test_id.as_deref() == Some("video-player"))
        .unwrap()
        .id;
    app.engine().control().dispatch_event(
        player,
        EventKind::NativeEvent,
        EventPayload::Native {
            name: "test.parental.lock".into(),
            data: serde_json::Value::Null,
        },
    );
    app.settle();

    let interval = || {
        crate::isolated::open_database(&path)
            .unwrap()
            .source_policy(source)
            .unwrap()
            .refresh_seconds
    };
    step(app.press(refresh));
    wait(&mut app, "Enter parental PIN");
    step(app.press("id:parental-cancel"));
    step(app.wait_for_gone("id:parental-card", Duration::from_secs(5)));
    assert!(app.screen().matches(refresh).unwrap());
    assert_eq!(interval(), 0);

    step(app.press(refresh));
    wait(&mut app, "Enter parental PIN");
    unlock_settings(&mut app, "2468");
    step(app.wait_for("id:playlist-menu-panel >> text:Automatic refresh: every hour"));
    assert_eq!(interval(), 3600);
}

#[test]
fn guide_data_mutations_wait_for_pin_and_cancel_keeps_the_store() {
    let Some(home) = isolated!() else { return };
    let guide = home.path().join("generated-guide.xml");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    std::fs::write(&guide, format!(
        "<tv><channel id=\"local-a\"><display-name>Local A</display-name></channel>\
         <programme channel=\"local-a\" start=\"{}\" stop=\"{}\"><title>Generated bulletin</title></programme></tv>",
        iptv_epg::format_xmltv_time(now - 60), iptv_epg::format_xmltv_time(now + 3600),
    )).unwrap();
    let mut settings = Settings::new();
    for (key, value) in [
        ("general.resume_last_channel", Value::Bool(false)),
        ("guide.autoplay", Value::Bool(false)),
        ("epg.update", Value::choice("on_request")),
        (
            "parental.require_pin_for",
            Value::choice("blocked_content_and_settings"),
        ),
        ("parental.unlock_window", Value::choice("every_time")),
    ] {
        settings.set(key, value).unwrap();
    }
    let fixture = personalization::launch_prepared(
        home,
        settings,
        |path, source| {
            crate::isolated::open_database(path)
                .unwrap()
                .set_guide_sources(
                    source,
                    &[iptv_store_sqlite::GuideSource {
                        feed: iptv_epg::FeedId(700),
                        provider_index: None,
                        url: iptv_providers::SecretUrl::new(guide.to_string_lossy()),
                        name: Some("Generated protected feed".into()),
                        enabled: true,
                        shift_minutes: 0,
                    }],
                )
                .unwrap();
        },
        |_| {},
        |_| {},
    );
    let (mut app, path, source) = (fixture.app, fixture.path, fixture.source);
    step(app.open_guide_groups());
    step(app.press_key("right"));
    personalization::menu(&mut app, "Protect channel with PIN");
    wait(&mut app, "Choose a new PIN");
    digits(&mut app, "2468");
    continue_entry(&mut app);
    wait(&mut app, "Confirm new PIN");
    digits(&mut app, "2468");
    continue_entry(&mut app);
    wait(&mut app, "Save your recovery code");
    step(app.press("text:I saved the code"));
    personalization::menu(&mut app, "Manage PIN-protected content…");
    wait(&mut app, "Blocked content");
    step(app.press("text:Lock now"));
    let snapshot = || {
        let store = crate::isolated::open_database(&path).unwrap();
        (
            store.epg_guide(source).unwrap(),
            store.guide_sources(source).unwrap(),
        )
    };
    let before = snapshot();
    assert_eq!(before.0.as_ref().unwrap().feeds[0].program_count, 1);
    // Playlists and their guide data are managed in the settings, which
    // this policy protects: the PIN is asked as they open (the earliest
    // point), and cancelling keeps them closed and the store as it was.
    let settings = "id:navigation-rail >> label:Settings";
    let open_settings = |app: &mut Headless, pin: Option<&str>| {
        if !app.screen().matches(settings).unwrap() {
            step(app.open_guide_groups());
            step(app.wait_for(settings));
        }
        step(app.press(settings));
        wait(app, "Enter parental PIN");
        match pin {
            Some(pin) => {
                unlock_settings(app, pin);
                step(app.wait_for("id:settings-screen"));
            }
            None => {
                step(app.press("id:parental-cancel"));
                step(app.wait_for_gone(
                    "id:parental-layer >> text:Enter parental PIN",
                    Duration::from_secs(5),
                ));
                assert!(!app.screen().matches("id:settings-screen").unwrap());
            }
        }
    };
    let guide_data = |app: &mut Headless| {
        step(app.open_playlist_actions("Synthetic personalization"));
        for _ in 0..30 {
            step(app.press_key("down"));
        }
        step(app.press_key("up"));
        step(app.press_key("up"));
        step(app.press("id:playlist-actions-list >> text:Guide data"));
        step(app.wait_for("text:Guide data · Synthetic personalization"));
    };
    open_settings(&mut app, None);
    assert_eq!(snapshot(), before);
    // Unlocked as they open, the settings' grant covers the update and
    // the source edit made there.
    open_settings(&mut app, Some("2468"));
    guide_data(&mut app);
    step(app.press("id:guide-data-list >> text:Update the guide now"));
    step(app.wait_for("text:Guide updated"));
    assert!(
        !app.screen()
            .matches("id:parental-layer >> text:Enter parental PIN")
            .unwrap()
    );
    step(app.press("id:guide-data-list >> text:1.  Generated protected feed"));
    step(app.press("id:guide-source-actions >> text:No time shift"));
    step(app.wait_outside(
        "authorized source edit is saved",
        Duration::from_secs(5),
        || snapshot().1[0].shift_minutes == 30,
    ));
    // Closing the settings revokes that grant (every use asks): opening
    // them again asks again, and cancelling keeps the stored guide.
    for _ in 0..4 {
        if !app.screen().matches("id:guide-sources-screen").unwrap() {
            break;
        }
        step(app.back());
    }
    step(app.back()); // the playlist's actions
    step(app.close_settings());
    let before_clear = snapshot();
    assert_eq!(before_clear.0.as_ref().unwrap().feeds[0].program_count, 1);
    open_settings(&mut app, None);
    assert_eq!(snapshot(), before_clear);
    open_settings(&mut app, Some("2468"));
    guide_data(&mut app);
    step(app.press("id:guide-data-list >> text:Delete stored guide data"));
    step(app.press_key("down"));
    step(app.press_key("enter"));
    step(app.wait_for("text:Guide data deleted"));
    assert!(snapshot().0.is_none());
    assert_eq!(
        snapshot().1,
        before_clear.1,
        "Clear retains the guide source"
    );
}

#[test]
fn setup_block_remote_unlock_change_and_recovery() {
    let Some(home) = isolated!() else { return };
    let mut settings = Settings::new();
    settings
        .set("general.resume_last_channel", Value::Bool(false))
        .unwrap();
    settings.set("guide.autoplay", Value::Bool(false)).unwrap();
    let fixture = personalization::start(home, settings);
    let (mut app, path, source) = (fixture.app, fixture.path, fixture.source);
    personalization::menu(&mut app, "Protect channel with PIN");
    wait(&mut app, "Choose a new PIN");
    // The on-screen keypad works with D-pad/OK alone (2, 4, 6, 8, Continue).
    for key in [
        "right", "enter", "down", "left", "enter", "right", "right", "enter", "down", "left",
        "enter", "down", "right", "enter",
    ] {
        step(app.press_key(key));
    }
    wait(&mut app, "Confirm new PIN");
    digits(&mut app, "2469");
    continue_entry(&mut app);
    wait(&mut app, "PINs did not match; choose a new PIN");
    digits(&mut app, "2468");
    continue_entry(&mut app);
    digits(&mut app, "2468");
    // Delay the credential commit so Back/Cancel races are deterministic.
    let writer = crate::store_latency::hold_writer(&fixture.home);
    continue_entry(&mut app);
    wait(&mut app, "Checking…");
    assert!(
        app.screen()
            .accessibility_state("id:parental-cancel")
            .unwrap()
            .disabled
    );
    step(app.back());
    assert!(app.shows("Checking…"));
    assert!(app.press_now("id:parental-cancel").is_err());
    writer.execute_batch("ROLLBACK").unwrap();
    wait(&mut app, "Save your recovery code");
    let code = app
        .screen()
        .texts()
        .into_iter()
        .find(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .unwrap()
        .to_owned();
    step(app.press("text:I saved the code"));
    step(app.wait_for("text:Content blocked"));
    let store = crate::isolated::open_database(&path).unwrap();
    assert!(store.parental_credential().unwrap().is_some());
    assert!(
        store
            .parental_blocks()
            .unwrap()
            .iter()
            .any(|target| target.source == source.0)
    );
    drop(store);
    // The manager has a footer after its content and Lock now. Saturating
    // Down must reach that actual Cancel control, rather than an invisible
    // keypad index or the destructive Lock now action.
    personalization::menu(&mut app, "Manage PIN-protected content…");
    wait(&mut app, "Blocked content");
    for _ in 0..5 {
        step(app.press_key("down"));
    }
    assert_eq!(
        app.screen()
            .span_style("id:parental-cancel >> text:Cancel")
            .unwrap()
            .color,
        nsh_core::Color((iptv_app::theme::FOCUSED_TEXT << 8) | 0xff)
    );
    step(app.press_key("enter"));
    step(app.wait_for_gone("text:Blocked content", Duration::from_secs(3)));
    assert!(
        !crate::isolated::open_database(&path)
            .unwrap()
            .parental_blocks()
            .unwrap()
            .is_empty()
    );
    // A manager selection completes one authorized operation without asking
    // for the same administrative PIN again after closing the manager.
    personalization::menu(&mut app, "Manage PIN-protected content…");
    // Cancel deliberately retired the previous administrative grant.
    wait(&mut app, "Enter parental PIN");
    digits(&mut app, "2468");
    continue_entry(&mut app);
    wait(&mut app, "Blocked content");
    let unblock = app
        .screen()
        .texts()
        .into_iter()
        .find(|text| text.starts_with("Unblock "))
        .unwrap()
        .to_owned();
    step(app.press(&format!("text:{unblock}")));
    step(app.wait_for("text:Content unblocked"));
    assert!(!app.shows("Enter parental PIN"));
    personalization::menu(&mut app, "Protect channel with PIN");
    step(app.wait_for("text:Content blocked"));
    // Close the settings grant explicitly before trying another viewing action.
    personalization::menu(&mut app, "Manage PIN-protected content…");
    wait(&mut app, "Blocked content");
    step(app.press("text:Lock now"));
    // The default blocked-content-only policy leaves unrelated settings open.
    settings_menu(&mut app);
    step(app.wait_for("id:settings-screen"));
    assert!(!app.shows("Enter parental PIN"));
    step(app.back());
    // Adding another provider from Playlists still requires the administrative PIN.
    crate::browse_fixture::open_add_playlist(&mut app);
    wait(&mut app, "Enter parental PIN");
    unlock_settings(&mut app, "2468");
    step(app.wait_for("id:wizard-form"));
    step(app.back());
    step(app.wait_for_gone("id:wizard-form", Duration::from_secs(5)));
    step(app.close_settings());
    step(app.press_key("tab"));
    step(app.press_key("enter"));
    step(app.run_for(Duration::from_millis(500)));
    wait(&mut app, "Enter parental PIN");
    digits(&mut app, "1357");
    continue_entry(&mut app);
    wait(&mut app, "Incorrect PIN or recovery code");
    step(app.press("text:Forgot PIN?"));
    wait(&mut app, "Recover parental PIN");
    step(app.type_text("id:parental-recovery-input", &code));
    continue_entry(&mut app);
    wait(&mut app, "Choose a new PIN");
    digits(&mut app, "8642");
    continue_entry(&mut app);
    digits(&mut app, "8642");
    continue_entry(&mut app);
    wait(&mut app, "Save your recovery code");
    let rotated = app
        .screen()
        .texts()
        .into_iter()
        .find(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .unwrap()
        .to_owned();
    assert_ne!(code, rotated);
    step(app.press("text:I saved the code"));
    wait(&mut app, "Enter parental PIN");
    digits(&mut app, "8642");
    continue_entry(&mut app);
    step(app.wait_for_gone("text:Enter parental PIN", Duration::from_secs(20)));
    // No credential or recovery code is persisted in the public settings JSON.
    let saved = std::fs::read_to_string(fixture.home.data_dir().join("settings.json")).unwrap();
    assert!(!saved.contains(&code));
    assert!(!saved.contains("8642"));
}

/// A PIN longer than four digits, entered on the keypad by D-pad (a remote
/// without number keys) and on number keys, when setting it and at unlock
/// (#282). OK on the keypad presses keys until Continue; after number keys
/// it submits.
#[test]
fn six_digit_pins_by_dpad_and_number_keys() {
    let Some(home) = isolated!() else { return };
    let mut settings = Settings::new();
    settings
        .set("general.resume_last_channel", Value::Bool(false))
        .unwrap();
    settings.set("guide.autoplay", Value::Bool(false)).unwrap();
    settings
        .set(
            "parental.require_pin_for",
            Value::Enum("blocked_content_and_settings".into()),
        )
        .unwrap();
    let fixture = personalization::start(home, settings);
    let mut app = fixture.app;
    personalization::menu(&mut app, "Protect channel with PIN");
    wait(&mut app, "Choose a new PIN");
    keypad(&mut app, "246813");
    wait(&mut app, "Confirm new PIN");
    keypad(&mut app, "246813");
    wait(&mut app, "Save your recovery code");
    step(app.press("text:I saved the code"));
    step(app.wait_for("text:Content blocked"));
    personalization::menu(&mut app, "Manage PIN-protected content…");
    wait(&mut app, "Blocked content");
    step(app.press("text:Lock now"));
    settings_menu(&mut app);
    wait(&mut app, "Enter parental PIN");
    keypad(&mut app, "246813");
    wait_for_unlock(&mut app);
    step(app.wait_for("text:Parental control"));
    // Changing it on number keys: OK submits after the sixth digit.
    step(app.press("text:Parental control"));
    step(app.press("text:Set the PIN"));
    wait(&mut app, "Enter current PIN");
    digits(&mut app, "246813");
    step(app.press_key("enter"));
    wait(&mut app, "Choose a new PIN");
    digits(&mut app, "135790");
    step(app.press_key("enter"));
    wait(&mut app, "Confirm new PIN");
    digits(&mut app, "135790");
    step(app.press_key("enter"));
    wait(&mut app, "Save your recovery code");
    step(app.press("text:I saved the code"));
    step(app.back());
    step(app.back());
    settings_menu(&mut app);
    wait(&mut app, "Enter parental PIN");
    digits(&mut app, "135790");
    step(app.press_key("enter"));
    step(app.wait_for_gone("text:Enter parental PIN", Duration::from_secs(20)));
}

#[test]
fn number_key_entry_protects_settings_and_changes_an_existing_pin() {
    let Some(home) = isolated!() else { return };
    let mut settings = Settings::new();
    settings
        .set("general.resume_last_channel", Value::Bool(false))
        .unwrap();
    settings.set("guide.autoplay", Value::Bool(false)).unwrap();
    settings
        .set(
            "parental.require_pin_for",
            Value::Enum("blocked_content_and_settings".into()),
        )
        .unwrap();
    let fixture = personalization::start(home, settings);
    let (mut app, path) = (fixture.app, fixture.path);
    personalization::menu(&mut app, "Protect channel with PIN");
    wait(&mut app, "Choose a new PIN");
    digits(&mut app, "2468");
    step(app.press_key("enter"));
    wait(&mut app, "Confirm new PIN");
    digits(&mut app, "2468");
    step(app.press_key("enter"));
    wait(&mut app, "Save your recovery code");
    step(app.press("text:I saved the code"));
    step(app.wait_for("text:Content blocked"));
    let previous = crate::isolated::open_database(&path)
        .unwrap()
        .parental_credential()
        .unwrap()
        .unwrap()
        .salt;
    personalization::menu(&mut app, "Manage PIN-protected content…");
    wait(&mut app, "Blocked content");
    step(app.press("text:Lock now"));
    settings_menu(&mut app);
    wait(&mut app, "Enter parental PIN");
    digits(&mut app, "2468");
    step(app.press_key("enter"));
    wait_for_unlock(&mut app);
    step(app.wait_for("text:Parental control"));
    step(app.press("text:Parental control"));
    step(app.press("text:Set the PIN"));
    wait(&mut app, "Enter current PIN");
    // A change verifies the existing PIN; choosing a replacement alone cannot bypass it.
    for pin in ["2469", "1357", "1357"] {
        digits(&mut app, pin);
        step(app.press_key("enter"));
    }
    wait(&mut app, "Incorrect PIN or recovery code");
    for pin in ["2468", "1357", "1357"] {
        digits(&mut app, pin);
        step(app.press_key("enter"));
    }
    wait(&mut app, "Save your recovery code");
    step(app.press("text:I saved the code"));
    let replaced = crate::isolated::open_database(&path)
        .unwrap()
        .parental_credential()
        .unwrap()
        .unwrap()
        .salt;
    assert_ne!(previous, replaced);
    step(app.back());
    step(app.back());
    settings_menu(&mut app);
    wait(&mut app, "Enter parental PIN");
    digits(&mut app, "2468");
    step(app.press_key("enter"));
    wait(&mut app, "Incorrect PIN or recovery code");
    digits(&mut app, "1357");
    step(app.press_key("enter"));
    step(app.wait_for_gone("text:Enter parental PIN", Duration::from_secs(20)));
}

#[test]
fn parental_setting_without_pin_requires_setup_under_default_policy() {
    let Some(home) = isolated!() else { return };
    let mut settings = Settings::new();
    settings
        .set("general.resume_last_channel", Value::Bool(false))
        .unwrap();
    settings.set("guide.autoplay", Value::Bool(false)).unwrap();
    let fixture = personalization::start(home, settings);
    let mut app = fixture.app;
    // Ordinary settings open without a PIN under the default policy.
    settings_menu(&mut app);
    step(app.wait_for("id:settings-screen"));
    assert!(!app.shows("Enter parental PIN"));
    step(app.press("text:Parental control"));
    step(app.wait_for("text:Protect live channels"));
    // Changing a parental.* setting with no PIN requires PIN setup first.
    step(app.press("text:Protect live channels"));
    wait(&mut app, "Choose a new PIN");
    step(app.press("id:parental-cancel"));
    step(app.wait_for_gone("text:Choose a new PIN", Duration::from_secs(5)));
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
mod hidden_window {
    use super::*;
    use nsh_core::element::Root;
    use nsh_core::prelude::*;
    use nsh_engine::EngineConfig;
    use std::sync::{Arc, Mutex};
    #[component]
    fn WindowHarness() -> impl IntoElement {
        <iptv_app::App as nsh_core::element::Component>::element(())
    }
    fn wait_main_visible(app: &mut Headless, visible: bool) {
        let deadline =
            std::time::Instant::now() + crate::isolated::scaled_duration(Duration::from_secs(5));
        loop {
            app.settle();
            if app
                .window_state("main")
                .unwrap()
                .is_some_and(|window| window.visible == visible)
            {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the recording window did not become visible={visible}"
            );
            std::thread::yield_now();
        }
    }
    fn reopen(app: &mut Headless) {
        step(app.reopen());
        wait_main_visible(app, true);
    }
    fn code(screen: &nsh_testing::Screen) -> Option<String> {
        screen
            .texts()
            .into_iter()
            .find(|text| text.len() == 32 && text.bytes().all(|b| b.is_ascii_hexdigit()))
            .map(str::to_owned)
    }

    #[test]
    fn hiding_a_window_during_pin_commit_gates_the_notice_and_stops_video() {
        use iptv_core::recording::{JobId, Request};
        use iptv_providers::{
            SecretUrl,
            model::{M3uSourceConfig, Source, SourceConfig},
        };
        use std::time::{SystemTime, UNIX_EPOCH};
        let Some(home) = isolated!() else { return };
        let root = home.data_dir();
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("iptv.sqlite");
        let mut store = crate::isolated::open_database(&path).unwrap();
        let source = store
            .add_source(&Source {
                name: "Generated recording owner".into(),
                config: SourceConfig::M3u(M3uSourceConfig {
                    location: SecretUrl::new("https://example.test/generated.m3u"),
                    user_agent: None,
                    referrer: None,
                    origin: None,
                }),
            })
            .unwrap();
        let catalog = iptv_providers::m3u::parse_m3u(personalization::M3U);
        store
            .replace_catalog(source, &catalog.groups, &catalog.channels.items, &[], &[])
            .unwrap();
        store
            .set_source_policy(
                source,
                iptv_store_sqlite::SourcePolicy {
                    refresh_on_start: false,
                    ..Default::default()
                },
            )
            .unwrap();
        store.set_active_source(source).unwrap();
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        store
            .schedule_recording(
                JobId(681),
                &Request {
                    source: source.0,
                    channel: catalog.channels.items[0].id.as_str().into(),
                    channel_name: "Generated recording channel".into(),
                    title: "Generated future program".into(),
                    start: now + 3600,
                    end: now + 7200,
                },
                now,
            )
            .unwrap();
        drop(store);
        let mut settings = Settings::new();
        settings
            .set("guide.stay_on_guide", Value::Bool(true))
            .unwrap();
        settings.set("guide.autoplay", Value::Bool(false)).unwrap();
        settings
            .set("general.resume_last_channel", Value::Bool(false))
            .unwrap();
        std::fs::write(root.join("settings.json"), settings.to_json_string()).unwrap();
        let mut config = EngineConfig {
            viewport: nsh_core::Size::new(px(1920.0), px(1080.0)),
            ..EngineConfig::new(Root::of::<WindowHarness>())
        };
        config.environment.os = if cfg!(target_os = "macos") {
            nsh_core::platform::Os::MacOs
        } else if cfg!(windows) {
            nsh_core::platform::Os::Windows
        } else {
            nsh_core::platform::Os::Linux
        };
        config.environment.idiom = nsh_core::platform::Idiom::Desktop;
        let mut app = Headless::start_controlled(config).unwrap();
        // Headless excludes hidden windows from its visible screen. Observe
        // mounted content separately to check that the notice itself is gated.
        let mounts = Arc::new(Mutex::new(nsh_testing::Screen::default()));
        let observed = mounts.clone();
        app.observe(move |_, batch| observed.lock().unwrap().apply(batch));
        step(app.wait_for("text:Local A"));
        step(app.press_key("home"));
        step(app.press_key("enter"));
        step(app.run_for(Duration::from_millis(500)));
        step(
            app.wait_outside("generated preview plays", Duration::from_secs(5), || {
                iptv_app::player_has_source(0)
            }),
        );
        personalization::menu(&mut app, "Protect channel with PIN");
        wait(&mut app, "Choose a new PIN");
        digits(&mut app, "2468");
        continue_entry(&mut app);
        digits(&mut app, "2468");
        let writer = crate::store_latency::hold_writer(&home);
        continue_entry(&mut app);
        wait(&mut app, "Checking…");
        step(app.press_window_close("main"));
        step(app.wait_outside(
            "main playback stopped on close",
            Duration::from_secs(5),
            || !iptv_app::player_has_source(0),
        ));
        assert!(!app.window_state("main").unwrap().unwrap().visible);
        assert!(!iptv_app::player_has_source(0));
        writer.execute_batch("ROLLBACK").unwrap();
        step(crate::isolated::wait_outside(
            &mut app,
            "PIN committed while the window is hidden",
            Duration::from_secs(20),
            || {
                crate::isolated::open_database(&path)
                    .ok()
                    .and_then(|store| store.parental_credential().ok().flatten())
                    .is_some()
            },
        ));
        step(app.wait_outside(
            "PIN entry mounted while hidden",
            Duration::from_secs(20),
            || {
                mounts
                    .lock()
                    .unwrap()
                    .matches("text:Enter parental PIN")
                    .unwrap()
            },
        ));
        assert!(
            code(&mounts.lock().unwrap()).is_none(),
            "hidden credential results never render their code before fresh verification"
        );
        assert!(!app.window_state("main").unwrap().unwrap().visible);
        assert!(
            !iptv_app::player_has_source(0),
            "the completed write never resumes hidden playback"
        );

        // Closing during an in-flight verification invalidates its grant.
        reopen(&mut app);
        wait(&mut app, "Enter parental PIN");
        assert!(code(app.screen()).is_none());
        let writer = crate::store_latency::hold_writer(&home);
        digits(&mut app, "2468");
        continue_entry(&mut app);
        wait(&mut app, "Checking…");
        step(app.press_window_close("main"));
        wait_main_visible(&mut app, false);
        writer.execute_batch("ROLLBACK").unwrap();
        reopen(&mut app);
        wait(&mut app, "Enter parental PIN");
        step(app.wait_for_gone("text:Checking…", Duration::from_secs(20)));
        assert!(
            code(app.screen()).is_none(),
            "a stale verify cannot redisplay the held credential"
        );
        assert!(!iptv_app::player_has_source(0));

        digits(&mut app, "2468");
        continue_entry(&mut app);
        wait(&mut app, "Save your recovery code");
        let saved =
            code(app.screen()).expect("fresh PIN verification reveals the committed result");
        step(app.press_window_close("main"));
        step(app.wait_outside(
            "PIN entry mounted after hiding",
            Duration::from_secs(20),
            || {
                mounts
                    .lock()
                    .unwrap()
                    .matches("text:Enter parental PIN")
                    .unwrap()
            },
        ));
        assert!(
            code(&mounts.lock().unwrap()).is_none(),
            "hiding an already visible notice gates it again"
        );
        reopen(&mut app);
        digits(&mut app, "2468");
        continue_entry(&mut app);
        wait(&mut app, "Save your recovery code");
        assert_eq!(
            code(app.screen()).as_deref(),
            Some(saved.as_str()),
            "re-authentication preserves, rather than rotates or loses, the code"
        );

        step(app.press_window_close("main"));
        wait_main_visible(&mut app, false);
        reopen(&mut app);
        step(app.back());
        assert!(code(app.screen()).is_none());
        personalization::menu(&mut app, "Protect channel with PIN");
        wait(&mut app, "Enter parental PIN");
        assert!(
            !iptv_app::player_has_source(0),
            "Cancel drops the held result and leaves access locked"
        );
        let store = crate::isolated::open_database(&path).unwrap();
        assert!(store.parental_credential().unwrap().is_some());
    }

    fn start_two_window_parental_fixture(home: &crate::isolated::Home) -> Headless {
        two_window_fixture(home, "https://example.test/generated.m3u")
    }

    /// The fixture over a playlist at `location`.
    fn two_window_fixture(home: &crate::isolated::Home, location: &str) -> Headless {
        use iptv_core::parental::Target;
        use iptv_providers::{
            SecretUrl,
            model::{M3uSourceConfig, Source, SourceConfig},
        };
        let root = home.data_dir();
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("iptv.sqlite");
        let mut store = crate::isolated::open_database(&path).unwrap();
        let source = store
            .add_source(&Source {
                name: "Generated parental owner".into(),
                config: SourceConfig::M3u(M3uSourceConfig {
                    location: SecretUrl::new(location),
                    user_agent: None,
                    referrer: None,
                    origin: None,
                }),
            })
            .unwrap();
        let catalog = iptv_providers::m3u::parse_m3u(personalization::M3U);
        store
            .replace_catalog(source, &catalog.groups, &catalog.channels.items, &[], &[])
            .unwrap();
        store
            .set_source_policy(
                source,
                iptv_store_sqlite::SourcePolicy {
                    refresh_on_start: false,
                    ..Default::default()
                },
            )
            .unwrap();
        store.set_active_source(source).unwrap();
        store
            .set_parental_credential(&iptv_store_sqlite::parental::ParentalCredential {
                salt: [0x63; 16],
                verifier: [
                    108, 253, 222, 238, 40, 38, 77, 8, 100, 135, 138, 42, 133, 48, 171, 236, 123,
                    169, 134, 85, 199, 28, 212, 46, 152, 192, 13, 230, 58, 195, 156, 119,
                ],
                recovery_verifier: [0; 32],
                failures: 0,
                retry_after: 0,
            })
            .unwrap();
        for channel in &catalog.channels.items[..2] {
            store
                .set_parental_blocked(&Target::live(source.0, channel.id.as_str()), true)
                .unwrap();
        }
        drop(store);
        let mut settings = Settings::new();
        settings
            .set("parental.live_enabled", Value::Bool(true))
            .unwrap();
        settings
            .set("guide.stay_on_guide", Value::Bool(false))
            .unwrap();
        // These cases exercise PIN delivery, not the Guide switch timer.
        // The controlled clock stays paused while the store verifies access.
        settings.set("guide.switch_delay", Value::ms(0)).unwrap();
        settings.set("guide.autoplay", Value::Bool(false)).unwrap();
        settings
            .set("general.resume_last_channel", Value::Bool(false))
            .unwrap();
        std::fs::write(root.join("settings.json"), settings.to_json_string()).unwrap();
        let mut config = EngineConfig {
            viewport: nsh_core::Size::new(px(1920.0), px(1080.0)),
            ..EngineConfig::new(Root::of::<WindowHarness>())
        };
        config.environment.os = if cfg!(target_os = "macos") {
            nsh_core::platform::Os::MacOs
        } else if cfg!(windows) {
            nsh_core::platform::Os::Windows
        } else {
            nsh_core::platform::Os::Linux
        };
        config.environment.idiom = nsh_core::platform::Idiom::Desktop;
        let mut app = Headless::start_controlled(config).unwrap();
        step(app.wait_for("id:app-ui >> text:Local A"));
        app
    }

    fn press_window_pin(app: &mut Headless, root: &str, pin: &str) {
        for digit in pin.chars() {
            step(app.press(&format!("{root} >> id:parental-layer >> text:{digit}")));
        }
        step(app.press(&format!("{root} >> id:parental-layer >> text:Continue")));
    }

    /// The provider edits a channel's record (a new logo; same source, same
    /// key) while the PIN prompt for it is open: entering the PIN still plays
    /// the channel (decision 26: a live choice is judged by its live identity,
    /// not by the whole record). The refresh is held at the provider until the
    /// prompt is up; the playlist it brings also adds "Local D", the signal
    /// that the new catalog replaced the old one before the PIN is entered.
    #[test]
    fn a_channel_record_edited_while_its_pin_prompt_is_open_still_plays_after_the_pin() {
        let Some(home) = isolated!() else { return };
        let edited: &'static str = Box::leak(
            format!(
                "{}#EXTINF:-1 group-title=\"Sport\",Local D\nhttp://example.test/d\n",
                personalization::M3U.replace("logo.svg", "edited-logo.svg")
            )
            .into_boxed_str(),
        );
        let (url, release) = crate::combined_playlists::held_playlist(edited);
        let mut app = two_window_fixture(&home, &url);
        crate::cov_data::rail(&mut app, "Playlists");
        crate::cov_data::act(&mut app, "Generated parental owner", "Refresh now");
        crate::cov_data::to_guide(&mut app);
        step(app.press("id:app-ui >> id:guide-row >> text:Local A"));
        step(app.wait_for_within(
            "id:app-ui >> id:parental-layer >> text:Enter parental PIN",
            Duration::from_secs(20),
        ));
        assert!(!iptv_app::player_has_source(0));
        // The provider answers: the edited record replaces the catalog.
        let (released, signal) = &*release;
        *released.lock().unwrap() = true;
        signal.notify_all();
        step(app.wait_for_import("id:app-ui >> id:guide-row >> text:Local D"));
        press_window_pin(&mut app, "id:app-ui", "2468");
        step(app.wait_outside(
            "the channel plays after the PIN",
            Duration::from_secs(10),
            || iptv_app::player_has_source(0),
        ));
    }

    #[test]
    fn protected_channel_opens_a_player_window_only_after_pin_approval() {
        let Some(home) = isolated!() else { return };
        let mut app = start_two_window_parental_fixture(&home);
        step(app.right_click("id:app-ui >> id:guide-row >> text:Local B"));
        step(app.press("id:menu-panel >> role:menuitem[Open in new window]"));
        step(app.wait_for_within(
            "id:app-ui >> id:parental-layer >> text:Enter parental PIN",
            Duration::from_secs(20),
        ));
        assert!(app.window_state("player-window-1").unwrap().is_none());
        assert!(!iptv_app::player_has_source(1));
        press_window_pin(&mut app, "id:app-ui", "2468");
        // The provisional window rolled back. A fresh session now owns surface 1.
        step(app.wait_for_within(
            "id:auxiliary-player-2 >> label:Video",
            Duration::from_secs(20),
        ));
        step(app.wait_outside(
            "protected channel plays in its new window",
            Duration::from_secs(10),
            || iptv_app::player_has_source(1),
        ));
        assert!(!iptv_app::player_has_source(0));
        step(app.press_window_close("player-window-2"));
        step(app.wait_outside(
            "the new window released its stream",
            Duration::from_secs(5),
            || !iptv_app::player_has_source(1),
        ));
    }

    // Hold the successful result before the store checks its window and prompt.
    fn hold_second_window_pin(app: &mut Headless) -> iptv_runtime::boundary_delay::BoundaryHold {
        let reply = iptv_runtime::boundary_delay::hold_next("store_results", "parental_verified");
        press_window_pin(app, "id:auxiliary-player-1", "2468");
        step(app.wait_for_within(
            "id:auxiliary-player-1 >> id:parental-layer >> text:Checking…",
            Duration::from_secs(20),
        ));
        step(app.wait_outside(
            "second window PIN verified",
            Duration::from_secs(20),
            || reply.is_entered(),
        ));
        reply
    }

    fn release_retired_pin(app: &mut Headless, reply: iptv_runtime::boundary_delay::BoundaryHold) {
        let discarded =
            iptv_runtime::boundary_delay::hold_next("store_results", "parental_verify_discarded");
        reply.release();
        step(app.wait_outside(
            "retired PIN reply discarded",
            Duration::from_secs(20),
            || discarded.is_entered(),
        ));
        discarded.release();
    }

    #[test]
    fn delayed_pin_in_second_window_does_not_lock_first_window() {
        let Some(home) = isolated!() else { return };
        let mut app = start_two_window_parental_fixture(&home);
        // Main window unlocks and plays blocked Local A.
        step(app.press("id:app-ui >> id:guide-row >> text:Local A"));
        step(app.wait_for_within(
            "id:app-ui >> id:parental-layer >> text:Enter parental PIN",
            Duration::from_secs(20),
        ));
        press_window_pin(&mut app, "id:app-ui", "2468");
        step(app.wait_for_gone(
            "id:app-ui >> id:parental-layer >> text:Enter parental PIN",
            Duration::from_secs(20),
        ));
        step(app.wait_outside(
            "main window plays unlocked Local A",
            Duration::from_secs(10),
            || iptv_app::player_has_source(0),
        ));
        // Enter fullscreen so the play bar can open a second window.
        step(app.press("id:app-ui >> id:guide-row >> text:Local A"));
        step(app.wait_for("id:app-ui >> label:Video"));
        // Open a second player window and request blocked Local B there.
        step(app.hover("id:app-ui >> label:Video"));
        step(app.play_bar_option("New window"));
        step(app.wait_for("id:auxiliary-player-1 >> id:guide-ui"));
        step(app.press("id:auxiliary-player-1 >> id:guide-row >> text:Local B"));
        step(app.wait_for_within(
            "id:auxiliary-player-1 >> id:parental-layer >> text:Enter parental PIN",
            Duration::from_secs(20),
        ));
        // Delay verification, then cancel the second window's prompt in flight.
        let reply = hold_second_window_pin(&mut app);
        step(app.press("id:auxiliary-player-1 >> id:parental-cancel"));
        step(app.wait_for_gone(
            "id:auxiliary-player-1 >> id:parental-layer >> text:Checking…",
            Duration::from_secs(5),
        ));
        release_retired_pin(&mut app, reply);
        step(app.press("id:auxiliary-player-1 >> id:guide-row >> text:Local B"));
        step(app.wait_for_within(
            "id:auxiliary-player-1 >> id:parental-layer >> text:Enter parental PIN",
            Duration::from_secs(20),
        ));
        // Advance past the 1s periodic parental enforcement tick.
        step(app.run_for(Duration::from_secs(2)));
        assert!(
            iptv_app::player_has_source(0),
            "cancelling or retiring a second window's PIN must not lock the first window"
        );
        assert!(
            !iptv_app::player_has_source(1),
            "a retired PIN verification must not grant playback in the second window"
        );
    }

    #[test]
    fn late_pin_reply_after_close_and_reopen_on_same_surface_is_ignored() {
        let Some(home) = isolated!() else { return };
        let mut app = start_two_window_parental_fixture(&home);
        step(app.press("id:app-ui >> id:guide-row >> text:Local A"));
        step(app.wait_for_within(
            "id:app-ui >> id:parental-layer >> text:Enter parental PIN",
            Duration::from_secs(20),
        ));
        press_window_pin(&mut app, "id:app-ui", "2468");
        step(app.wait_for_gone(
            "id:app-ui >> id:parental-layer >> text:Enter parental PIN",
            Duration::from_secs(20),
        ));
        step(app.wait_outside(
            "main window plays unlocked Local A",
            Duration::from_secs(10),
            || iptv_app::player_has_source(0),
        ));
        step(app.press("id:app-ui >> id:guide-row >> text:Local A"));
        step(app.wait_for("id:app-ui >> label:Video"));
        step(app.hover("id:app-ui >> label:Video"));
        step(app.play_bar_option("New window"));
        step(app.wait_for("id:auxiliary-player-1 >> id:guide-ui"));
        step(app.press("id:auxiliary-player-1 >> id:guide-row >> text:Local B"));
        step(app.wait_for_within(
            "id:auxiliary-player-1 >> id:parental-layer >> text:Enter parental PIN",
            Duration::from_secs(20),
        ));
        let reply = hold_second_window_pin(&mut app);
        // Close the secondary window while verification is in flight, then open
        // a new window that reuses surface 1 before the reply arrives.
        step(app.press_window_close("player-window-1"));
        step(app.wait_for_gone(
            "id:auxiliary-player-1 >> id:guide-ui",
            Duration::from_secs(5),
        ));
        assert!(app.window_state("player-window-1").unwrap().is_none());
        // Reopen while the PIN reply is held, even if the main play bar has hidden.
        step(app.press_key("mod+n"));
        step(app.wait_for("id:auxiliary-player-2 >> id:guide-ui"));
        release_retired_pin(&mut app, reply);
        step(app.press("id:auxiliary-player-2 >> id:guide-row >> text:Local B"));
        step(app.wait_for_within(
            "id:auxiliary-player-2 >> id:parental-layer >> text:Enter parental PIN",
            Duration::from_secs(20),
        ));
        step(app.run_for(Duration::from_secs(2)));
        assert!(
            iptv_app::player_has_source(0),
            "closing a secondary window during PIN verification must not lock the main window"
        );
        assert!(
            !iptv_app::player_has_source(1),
            "a late reply from the closed window must not unlock the reused surface"
        );
    }

    #[test]
    fn delayed_parental_check_across_hide_and_reopen_does_not_open_prompt() {
        use iptv_core::recording::{JobId, Request};
        use iptv_providers::{
            SecretUrl,
            model::{M3uSourceConfig, Source, SourceConfig},
        };
        use std::time::{SystemTime, UNIX_EPOCH};
        let Some(home) = isolated!() else { return };
        let root = home.data_dir();
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("iptv.sqlite");
        let mut store = crate::isolated::open_database(&path).unwrap();
        let source = store
            .add_source(&Source {
                name: "Generated recording owner".into(),
                config: SourceConfig::M3u(M3uSourceConfig {
                    location: SecretUrl::new("https://example.test/generated.m3u"),
                    user_agent: None,
                    referrer: None,
                    origin: None,
                }),
            })
            .unwrap();
        let catalog = iptv_providers::m3u::parse_m3u(personalization::M3U);
        store
            .replace_catalog(source, &catalog.groups, &catalog.channels.items, &[], &[])
            .unwrap();
        store
            .set_source_policy(
                source,
                iptv_store_sqlite::SourcePolicy {
                    refresh_on_start: false,
                    ..Default::default()
                },
            )
            .unwrap();
        store.set_active_source(source).unwrap();
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        store
            .schedule_recording(
                JobId(682),
                &Request {
                    source: source.0,
                    channel: catalog.channels.items[0].id.as_str().into(),
                    channel_name: "Generated recording channel".into(),
                    title: "Generated future program".into(),
                    start: now + 3600,
                    end: now + 7200,
                },
                now,
            )
            .unwrap();
        drop(store);
        let mut settings = Settings::new();
        settings
            .set("guide.stay_on_guide", Value::Bool(true))
            .unwrap();
        settings.set("guide.autoplay", Value::Bool(false)).unwrap();
        settings
            .set("general.resume_last_channel", Value::Bool(false))
            .unwrap();
        std::fs::write(root.join("settings.json"), settings.to_json_string()).unwrap();
        let mut config = EngineConfig {
            viewport: nsh_core::Size::new(px(1920.0), px(1080.0)),
            ..EngineConfig::new(Root::of::<WindowHarness>())
        };
        config.environment.os = if cfg!(target_os = "macos") {
            nsh_core::platform::Os::MacOs
        } else if cfg!(windows) {
            nsh_core::platform::Os::Windows
        } else {
            nsh_core::platform::Os::Linux
        };
        config.environment.idiom = nsh_core::platform::Idiom::Desktop;
        let mut app = Headless::start_controlled(config).unwrap();
        step(app.wait_for("text:Local A"));
        // Hold the actual reply across both window transitions.
        let reply = iptv_runtime::boundary_delay::hold_next("store_results", "parental_check");
        personalization::menu(&mut app, "Protect channel with PIN");
        let wait = Duration::from_secs(10);
        step(app.wait_outside("parental check returned", wait, || reply.is_entered()));
        step(app.press_window_close("main"));
        wait_main_visible(&mut app, false);
        reopen(&mut app);
        let discarded =
            iptv_runtime::boundary_delay::hold_next("store_results", "parental_check_discarded");
        reply.release();
        step(
            app.wait_outside("stale parental reply discarded", wait, || {
                discarded.is_entered()
            }),
        );
        discarded.release();
        assert!(
            !app.screen()
                .matches("id:parental-layer >> text:Choose a new PIN")
                .unwrap()
                && !app
                    .screen()
                    .matches("id:parental-layer >> text:Enter parental PIN")
                    .unwrap(),
            "a parental check started before hiding the window must not open a prompt after reopen"
        );
    }
}
