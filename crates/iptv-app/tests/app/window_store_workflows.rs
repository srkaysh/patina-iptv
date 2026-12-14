//! The real secondary window reads its own menu and shares playlist policy.

use crate::AppHeadlessExt;
use std::{path::Path, time::Duration};

use iptv_providers::{
    SecretUrl,
    model::{M3uSourceConfig, Source, SourceConfig},
};
use iptv_store_sqlite::{SourceId, SourcePolicy, Store};
use nsh_core::{Checked, Size, element::Root, prelude::px};
use nsh_engine::EngineConfig;

use crate::{Headless, isolated::open_database};

fn seed(store: &mut Store, directory: &Path, name: &str, refresh_on_start: bool) -> SourceId {
    let content = format!(
        "#EXTM3U\n#EXTINF:-1 group-title=\"Generated\",Channel {name}\nhttp://127.0.0.1:9/{name}\n"
    );
    let path = directory.join(format!("{name}.m3u"));
    std::fs::write(&path, &content).unwrap();
    let id = store
        .add_source(&Source {
            name: name.to_owned(),
            config: SourceConfig::M3u(M3uSourceConfig {
                location: SecretUrl::new(path.to_string_lossy()),
                user_agent: None,
                referrer: None,
                origin: None,
            }),
        })
        .unwrap();
    let cached = if refresh_on_start {
        content.replace("Channel ", "Cached ")
    } else {
        content
    };
    let catalog = iptv_providers::m3u::parse_m3u(&cached);
    store
        .replace_catalog(id, &catalog.groups, &catalog.channels.items, &[], &[])
        .unwrap();
    store
        .set_source_policy(
            id,
            SourcePolicy {
                refresh_on_start,
                ..Default::default()
            },
        )
        .unwrap();
    id
}

#[test]
fn secondary_playlist_menu_has_its_own_overlay_and_writes_shared_visibility() {
    let Some(home) = isolated!() else { return };
    let dir = home.data_dir();
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("iptv.sqlite");
    let mut store = open_database(&path).unwrap();
    let alpha = seed(&mut store, home.path(), "Alpha", true);
    seed(&mut store, home.path(), "Beta", true);
    store.set_all_playlists(true).unwrap();
    drop(store);
    crate::browse_fixture::two_step_preview_with(home.path(), |settings| {
        settings
            .set(
                "general.resume_last_channel",
                iptv_settings::Value::Bool(false),
            )
            .unwrap();
    });

    let mut app = desktop_app();
    let main_group = "id:app-ui >> id:guide-groups >> role:tab[All playlists]";
    let main_checkbox = "id:app-ui >> id:menu-panel >> role:checkbox[Alpha]";
    let auxiliary = "id:auxiliary-player-1";
    let auxiliary_group = format!("{auxiliary} >> id:guide-groups >> role:tab[All playlists]");
    let auxiliary_menu = format!("{auxiliary} >> id:menu-panel");
    let checkbox = format!("{auxiliary_menu} >> role:checkbox[Alpha]");

    let open_main_menu = |app: &mut Headless| {
        app.wait_for("id:app-ui >> id:guide-ui").unwrap();
        // The guide grid can be visible with the groups pane collapsed.
        app.open_guide_groups().unwrap();
        app.wait_for(main_group).unwrap();
        app.right_click(main_group).unwrap();
    };
    // A schedule replacement closes auxiliary menus that hold row indices.
    // Wait for both refreshed names, which the cached catalogs do not have.
    for name in ["Alpha", "Beta"] {
        app.wait_for_import(&format!("id:app-ui >> id:guide-row >> text:Channel {name}"))
            .unwrap();
    }
    open_main_menu(&mut app);
    app.wait_for(main_checkbox).unwrap();

    open_player_window(&mut app);
    app.wait_for(&format!(
        "{auxiliary} >> id:guide-row >> text:Channel Alpha"
    ))
    .unwrap();
    assert!(!app.screen().matches(&checkbox).unwrap());
    assert!(app.screen().matches(main_checkbox).unwrap());

    app.press_key("tab").unwrap();
    app.wait_for(&auxiliary_group).unwrap();
    app.press_remote_in(nsh_tv::RemoteKey::Menu, Some("auxiliary-player-1"))
        .unwrap();
    app.wait_for(&checkbox).unwrap();
    assert_eq!(
        app.screen().accessibility_state(&checkbox).unwrap().checked,
        Some(Checked::True)
    );
    assert!(app.screen().matches(main_checkbox).unwrap());
    app.press_key("enter").unwrap();
    app.wait_outside(
        "secondary checkbox updates the stored playlist policy",
        Duration::from_secs(8),
        || {
            open_database(&path)
                .ok()
                .and_then(|db| db.source_policy(alpha).ok())
                .is_some_and(|policy| !policy.enabled)
        },
    )
    .unwrap();

    app.press_window_close("player-window-1").unwrap();
    app.wait_for_gone(auxiliary, Duration::from_secs(5))
        .unwrap();
    if !app.screen().matches(main_checkbox).unwrap() {
        open_main_menu(&mut app);
    }
    app.wait_until(
        "the main window sees the policy written through the secondary menu",
        Duration::from_secs(8),
        |screen| {
            screen
                .accessibility_state(main_checkbox)
                .is_ok_and(|state| state.checked == Some(Checked::False))
        },
    )
    .unwrap();
}

fn desktop_app() -> Headless {
    use nsh_core::platform::{Idiom, Os};
    let mut config = EngineConfig {
        viewport: Size::new(px(1280.0), px(720.0)),
        ..EngineConfig::new(Root::of::<iptv_app::App>())
    };
    config.environment.idiom = Idiom::Desktop;
    config.environment.os = if cfg!(target_os = "macos") {
        Os::MacOs
    } else if cfg!(windows) {
        Os::Windows
    } else {
        Os::Linux
    };
    Headless::start_controlled(config).unwrap()
}

fn open_player_window(app: &mut Headless) {
    app.press_key(if cfg!(target_os = "macos") {
        "cmd+n"
    } else {
        "ctrl+n"
    })
    .unwrap();
}

fn enter_pin(app: &mut Headless, layer: &str, pin: &str) {
    for digit in pin.chars() {
        app.press(&format!("{layer} >> text:{digit}")).unwrap();
    }
}

fn recovery_code(app: &Headless) -> Option<String> {
    app.screen()
        .texts()
        .into_iter()
        .find(|text| text.len() == 32 && text.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .map(str::to_owned)
}

#[test]
fn closing_a_window_during_pin_recovery_passes_the_result_to_the_main_window() {
    let Some(home) = isolated!() else { return };
    let dir = home.data_dir();
    std::fs::create_dir_all(&dir).unwrap();
    let mut store = open_database(dir.join("iptv.sqlite")).unwrap();
    let alpha = seed(&mut store, home.path(), "Alpha", false);
    store.set_active_source(alpha).unwrap();
    drop(store);
    crate::browse_fixture::two_step_preview_with(home.path(), |settings| {
        settings
            .set("guide.autoplay", iptv_settings::Value::Bool(false))
            .unwrap();
        settings
            .set(
                "general.resume_last_channel",
                iptv_settings::Value::Bool(false),
            )
            .unwrap();
    });
    let mut app = desktop_app();
    let main_row = "id:app-ui >> id:guide-row >> text:Channel Alpha";
    let main_pin = "id:app-ui >> id:parental-layer";
    let secondary_row = "id:auxiliary-player-1 >> id:guide-row >> text:Channel Alpha";
    let secondary_pin = "id:auxiliary-player-1 >> id:parental-layer";
    let wait = Duration::from_secs(20);

    app.wait_for(main_row).unwrap();
    app.right_click(main_row).unwrap();
    let protect = "id:app-ui >> id:menu-panel >> text:Protect channel with PIN";
    app.wait_for(protect).unwrap();
    app.press(protect).unwrap();
    app.wait_for_within(&format!("{main_pin} >> text:Choose a new PIN"), wait)
        .unwrap();
    enter_pin(&mut app, main_pin, "2468");
    app.press(&format!("{main_pin} >> text:Continue")).unwrap();
    app.wait_for_within(&format!("{main_pin} >> text:Confirm new PIN"), wait)
        .unwrap();
    enter_pin(&mut app, main_pin, "2468");
    app.press(&format!("{main_pin} >> text:Continue")).unwrap();
    app.wait_for_within(&format!("{main_pin} >> text:Save your recovery code"), wait)
        .unwrap();
    let original = recovery_code(&app).expect("setup gives the test a synthetic recovery code");
    app.press(&format!("{main_pin} >> text:I saved the code"))
        .unwrap();
    app.wait_for_within("text:Content blocked", wait).unwrap();

    open_player_window(&mut app);
    app.wait_for(secondary_row).unwrap();
    app.press(secondary_row).unwrap();
    app.wait_for_within(&format!("{secondary_pin} >> text:Enter parental PIN"), wait)
        .unwrap();
    assert!(
        !app.screen()
            .matches(&format!("{main_pin} >> text:Enter parental PIN"))
            .unwrap()
    );
    app.press(&format!("{secondary_pin} >> text:Forgot PIN?"))
        .unwrap();
    app.wait_for_within(
        &format!("{secondary_pin} >> text:Recover parental PIN"),
        wait,
    )
    .unwrap();
    app.type_text(
        &format!("{secondary_pin} >> id:parental-recovery-input"),
        &original,
    )
    .unwrap();
    app.press(&format!("{secondary_pin} >> text:Continue"))
        .unwrap();
    app.wait_for_within(&format!("{secondary_pin} >> text:Choose a new PIN"), wait)
        .unwrap();
    enter_pin(&mut app, secondary_pin, "8642");
    app.press(&format!("{secondary_pin} >> text:Continue"))
        .unwrap();
    app.wait_for_within(&format!("{secondary_pin} >> text:Confirm new PIN"), wait)
        .unwrap();
    enter_pin(&mut app, secondary_pin, "8642");

    let writer = crate::store_latency::hold_writer(&home);
    app.press(&format!("{secondary_pin} >> text:Continue"))
        .unwrap();
    app.wait_for_within(&format!("{secondary_pin} >> text:Checking…"), wait)
        .unwrap();
    app.press_window_close("player-window-1").unwrap();
    app.wait_for_gone("id:auxiliary-player-1", wait).unwrap();
    writer.execute_batch("ROLLBACK").unwrap();

    app.wait_for_within(&format!("{main_pin} >> text:Enter parental PIN"), wait)
        .unwrap();
    assert!(recovery_code(&app).is_none());
    enter_pin(&mut app, main_pin, "8642");
    app.press(&format!("{main_pin} >> text:Continue")).unwrap();
    app.wait_for_within(&format!("{main_pin} >> text:Save your recovery code"), wait)
        .unwrap();
    assert!(recovery_code(&app).is_some_and(|rotated| rotated != original));
}
