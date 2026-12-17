use crate::AppHeadlessExt;
use crate::personalization;
use iptv_settings::Settings;
use iptv_store_sqlite::{ChannelQuery, ChannelScope};
use personalization::*;
use std::time::Duration;

#[test]
fn copy_channels_from_the_guide_is_scoped_to_its_group() {
    let Some(home) = isolated!() else { return };
    let mut f = start(home, Settings::new());
    let app = &mut f.app;
    group(app, "News");
    menu(app, "Copy channels to a group…");
    step(app.wait_for("text:0 selected · 2 matching · 2 total"));
    assert!(
        !app.screen()
            .matches("id:custom-groups-screen >> text:Local C")
            .unwrap()
    );
}

#[test]
fn guide_group_rename_requires_a_custom_name_and_can_restore_a_provider_name() {
    let Some(home) = isolated!() else { return };
    let mut f = launch_prepared(
        home,
        Settings::new(),
        |path, source| {
            crate::isolated::open_database(path)
                .unwrap()
                .create_custom_group(source, "Generated custom")
                .unwrap();
        },
        |_| {},
        |_| {},
    );
    let app = &mut f.app;
    step(app.set_environment("desktop", |env| {
        env.os = nsh_core::platform::Os::Linux;
        env.idiom = nsh_core::platform::Idiom::Desktop;
    }));
    step(app.open_guide_groups());
    step(app.right_click("id:guide-groups >> text:Generated custom"));
    step(app.press("id:menu-panel >> text:Rename group name"));
    step(app.wait_for("text:Display name"));
    step(app.clear("text:Generated custom"));
    step(app.submit("text:Enter text"));
    step(app.wait_for("id:app-notice >> text:Enter a group name."));
    assert!(app.screen().matches("text:Display name").unwrap());

    step(app.type_text("text:Enter text", "   "));
    step(app.press("id:organization-name-sheet >> text:Done"));
    assert!(app.screen().matches("text:Display name").unwrap());
    let groups = crate::isolated::open_database(&f.path)
        .unwrap()
        .custom_groups(f.source)
        .unwrap();
    assert_eq!(groups[0].name, "Generated custom");
    step(app.clear("text:/^ {3}$/"));
    step(app.type_text("text:Enter text", "Custom renamed"));
    step(app.submit("text:Custom renamed"));
    step(app.wait_for_gone("text:Display name", Duration::from_secs(5)));

    step(app.right_click("id:guide-groups >> text:News"));
    step(app.press("id:menu-panel >> text:Rename group name"));
    step(app.wait_for("text:Display name"));
    step(app.clear("text:News"));
    step(app.type_text("text:Empty restores the provider name", "Generated news"));
    step(app.submit("text:Generated news"));
    step(app.wait_for_gone("text:Display name", Duration::from_secs(5)));
    step(app.wait_for("id:guide-groups >> text:Generated news"));
    step(app.right_click("id:guide-groups >> text:Generated news"));
    step(app.press("id:menu-panel >> text:Rename group name"));
    step(app.wait_for("text:Display name"));
    step(app.clear("text:Generated news"));
    step(app.submit("text:Empty restores the provider name"));
    step(app.wait_for_gone("text:Display name", Duration::from_secs(5)));
    step(app.wait_for("id:guide-groups >> text:News"));
    step(app.wait_for("id:guide-groups >> text:Custom renamed"));
}

#[test]
fn custom_groups_filter_select_copy_move_rename_delete_and_restore_focus() {
    let Some(home) = isolated!() else { return };
    let mut f = start(home, Settings::new());
    let app = &mut f.app;
    menu(app, "New group…");
    step(app.wait_for("id:custom-groups-screen"));
    // Blank and canceled drafts do not create groups.
    step(app.press("text:New group"));
    step(app.submit("text:Enter text"));
    assert!(
        crate::isolated::open_database(&f.path)
            .unwrap()
            .custom_groups(f.source)
            .unwrap()
            .is_empty()
    );
    step(app.press("text:Cancel"));
    new_group(app, "My group");
    new_group(app, "Second group");
    step(app.press("text:Browse all channels"));
    step(app.wait_for("text:Search · all channels"));
    step(app.press("text:Search · all channels"));
    step(app.type_text("text:Enter text", "local a"));
    step(app.submit("text:local a"));
    step(app.wait_for("text:0 selected · 1 matching · 3 total"));
    // Remote navigation reaches selection, clearing and individual rows.
    step(app.press_key("down"));
    step(app.press_key("enter"));
    step(app.wait_for("text:1 selected · 1 matching · 3 total"));
    step(app.press_key("down"));
    step(app.press_key("enter"));
    step(app.wait_for("text:0 selected · 1 matching · 3 total"));
    step(app.press_key("down"));
    step(app.press_key("down"));
    step(app.press_key("enter"));
    step(app.wait_for("text:1 selected · 1 matching · 3 total"));
    step(app.press_key("up"));
    step(app.wait_for("text:Search · local a"));
    step(app.press("text:Search · local a"));
    step(app.clear("text:local a"));
    step(app.type_text("text:Enter text", "local b"));
    step(app.submit("text:local b"));
    step(app.wait_for("text:Select filtered"));
    step(app.press("text:Select filtered"));
    step(app.wait_for("text:2 selected · 1 matching · 3 total"));
    step(app.press("text:Copy selected"));
    step(app.back());
    step(app.wait_for("text:2 selected · 1 matching · 3 total"));
    step(app.press("text:Copy selected"));
    step(app.wait_for("text:My group · 0 channels"));
    step(app.press("text:My group · 0 channels"));
    step(app.wait_for("text:2 channels copied."));
    step(app.wait_for("text:0 selected · 1 matching · 3 total"));
    step(app.back());
    step(app.wait_for("text:My group · 2 channels"));
    step(app.press("text:My group · 2 channels"));
    step(app.wait_for("text:Edit members"));
    step(app.press("text:Edit members"));
    step(app.wait_for("text:Select filtered"));
    step(app.press("text:Select filtered"));
    step(app.wait_for("text:Move selected"));
    step(app.press("text:Move selected"));
    assert!(
        !app.shows("My group · 2 channels"),
        "cannot move to the source group"
    );
    step(app.press("text:Second group · 0 channels"));
    step(app.wait_for("text:2 channels moved."));
    step(app.wait_for("text:0 selected · 0 matching · 0 total"));
    let groups = crate::isolated::open_database(&f.path)
        .unwrap()
        .custom_groups(f.source)
        .unwrap();
    assert_eq!(groups[0].channel_count, 0);
    assert_eq!(groups[1].channel_count, 2);
    step(app.back());
    step(app.back());
    step(app.wait_for("text:Second group · 2 channels"));
    step(app.press("text:Second group · 2 channels"));
    step(app.wait_for("text:Rename group"));
    step(app.press("text:Rename group"));
    step(app.clear("text:Second group"));
    step(app.type_text("text:Enter text", "Renamed group"));
    step(app.submit("text:Renamed group"));
    step(app.wait_for_gone("text:Group name", Duration::from_secs(5)));
    step(app.wait_for("text:Reorder members"));
    step(app.press("text:Reorder members"));
    step(app.wait_for("id:organization-row-1"));
    step(app.drag(
        "id:reorder-handle-1",
        nsh_core::geometry::point(nsh_core::prelude::px(0.0), nsh_core::prelude::px(-52.0)),
    ));
    step(app.press("id:organization-screen >> text:Done"));
    step(app.wait_for_gone("id:organization-screen", Duration::from_secs(5)));
    let s = crate::isolated::open_database(&f.path).unwrap();
    let id = s.custom_groups(f.source).unwrap()[1].id;
    let members = s
        .load_channels(
            f.source,
            &ChannelQuery {
                scope: ChannelScope::Custom(id),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(members[0].name, "Local B");
    drop(s);
    step(app.press("text:Edit members"));
    step(app.wait_for("text:Search · all channels"));
    step(app.press("text:Search · all channels"));
    step(app.type_text("text:Enter text", "local b"));
    step(app.submit("text:local b"));
    step(app.wait_for("text:Select filtered"));
    step(app.press("text:Select filtered"));
    step(app.wait_for("text:Remove selected"));
    step(app.press("text:Remove selected"));
    step(app.wait_for("text:/ · 1 total$/"));
    assert_eq!(
        crate::isolated::open_database(&f.path)
            .unwrap()
            .load_channels(
                f.source,
                &ChannelQuery {
                    scope: ChannelScope::Custom(id),
                    ..Default::default()
                }
            )
            .unwrap()
            .len(),
        1
    );
    step(app.back());
    // Delete confirmation defaults to Cancel; remote OK keeps the group.
    step(app.press("text:Delete group"));
    step(app.press_key("enter"));
    assert_eq!(
        crate::isolated::open_database(&f.path)
            .unwrap()
            .custom_groups(f.source)
            .unwrap()
            .len(),
        2
    );
    step(app.press("text:Delete group"));
    step(app.press_key("down"));
    step(app.press_key("enter"));
    step(app.wait_for("text:1 custom group"));
    assert_eq!(
        crate::isolated::open_database(&f.path)
            .unwrap()
            .load_channels(f.source, &ChannelQuery::default())
            .unwrap()
            .len(),
        3
    );
    step(app.back());
    step(app.wait_for_gone("id:custom-groups-screen", Duration::from_secs(2)));
    group(app, "My group");
    step(app.wait_for("text:This group has no channels."));
    // An empty custom list remains addressable in the guide and manageable.
    step(app.open_guide_groups());
    step(app.wait_for("text:All channels >> nth=0"));
    step(app.press("text:All channels >> nth=0"));
    step(app.press_key("right"));
    step(app.wait_for("role:button[Remove Local A from favorites]"));
}

#[test]
fn a_group_edit_finishes_after_its_editor_is_closed_during_write_contention() {
    let Some(home) = isolated!() else { return };
    let mut f = start(home, Settings::new());
    let app = &mut f.app;
    menu(app, "New group…");
    step(app.wait_for("id:custom-groups-screen"));
    step(app.press("text:New group"));
    step(app.type_text("text:Enter text", "Pending synthetic group"));
    let lock = rusqlite::Connection::open(&f.path).unwrap();
    lock.pragma_update(None, "key", format!("x'{}'", "54".repeat(32)))
        .unwrap();
    lock.execute_batch("BEGIN IMMEDIATE").unwrap();
    step(app.submit("text:Pending synthetic group"));
    // Dismiss the text editor and the group screen while the commit is blocked.
    step(app.back());
    step(app.back());
    step(app.wait_for_gone("id:custom-groups-screen", Duration::from_secs(2)));
    lock.execute_batch("ROLLBACK").unwrap();
    // The late completion must update the guide, without reopening its editor.
    step(app.open_guide_groups());
    step(app.wait_for_within(
        "id:guide-groups >> text:Pending synthetic group",
        Duration::from_secs(10),
    ));
    assert!(!app.screen().matches("id:custom-groups-screen").unwrap());
}

#[test]
fn guide_group_controls_and_channel_visibility_work_without_a_pin() {
    use nsh_core::{geometry::point, prelude::px};

    let Some(home) = isolated!() else { return };
    let mut f = start(home, Settings::new());
    let app = &mut f.app;
    group(app, "News");
    let checked = |state| {
        move |screen: &nsh_testing::Screen| {
            screen
                .accessibility_state("id:organization-row-1")
                .is_ok_and(|row| row.checked == Some(state))
        }
    };
    menu(app, "Manage hidden channels…");
    step(app.wait_for("text:Show in guide"));
    step(app.wait_until(
        "visible channel switch",
        Duration::from_secs(5),
        checked(nsh_core::Checked::True),
    ));
    step(app.press_key("right"));
    assert!(checked(nsh_core::Checked::True)(app.screen()));
    step(app.press("text:Hide all"));
    step(app.wait_for("text:Confirm"));
    step(app.press_key("enter")); // Cancel is the default.
    step(app.wait_for_gone("text:Confirm", Duration::from_secs(5)));
    assert!(checked(nsh_core::Checked::True)(app.screen()));
    step(app.press("id:organization-row-1"));
    step(app.wait_until(
        "hidden channel switch",
        Duration::from_secs(5),
        checked(nsh_core::Checked::False),
    ));
    step(app.back());
    step(app.wait_for_gone(
        "role:button[Remove Local B from favorites]",
        Duration::from_secs(5),
    ));

    menu(app, "Manage hidden channels…");
    step(app.wait_until(
        "hidden channel switch",
        Duration::from_secs(5),
        checked(nsh_core::Checked::False),
    ));
    step(app.press("id:organization-row-1"));
    step(app.wait_until(
        "visible channel switch",
        Duration::from_secs(5),
        checked(nsh_core::Checked::True),
    ));
    step(app.back());
    step(app.wait_for("role:button[Remove Local B from favorites]"));

    menu(app, "Manage blocked channels…");
    step(app.wait_for("id:organization-row-0 >> text:Unblocked"));
    step(app.press_key("enter"));
    step(app.wait_for("id:organization-row-0 >> text:Blocked"));
    assert!(!app.screen().matches("id:parental-card").unwrap());
    step(app.back());
    step(app.press_key("enter"));
    step(app.run_for(Duration::from_millis(500)));
    step(app.wait_for("text:Unblock this channel to play it."));
    menu(app, "Unblock channel");
    step(app.wait_for("text:Content unblocked"));

    // The desktop's group context can be opened without first entering it.
    step(app.set_environment("desktop", |env| {
        env.os = nsh_core::platform::Os::Linux;
        env.idiom = nsh_core::platform::Idiom::Desktop;
    }));
    step(app.set_viewport(nsh_core::Size::new(
        nsh_core::prelude::px(1280.0),
        nsh_core::prelude::px(800.0),
    )));
    step(app.press_key("tab"));
    step(app.wait_for("id:guide-groups >> text:News"));
    step(app.press_key("shift+f10"));
    assert_eq!(
        app.panel_texts("menu-panel"),
        [
            "News",
            "Rename group name",
            "Restore group name",
            "Block group",
            "Hide group",
            "Manage groups",
            "Reorder group",
            "Group order: Custom order",
            "Reorder channel",
            "Channel order: Custom order",
        ]
    );
    let restore = "id:menu-panel >> role:menuitem[Restore group name]";
    assert!(app.screen().accessibility_state(restore).unwrap().disabled);
    step(app.back());
    step(app.right_click("id:guide-groups >> text:News"));
    step(app.press("id:menu-panel >> text:Rename group name"));
    step(app.wait_for("text:Display name"));
    step(app.submit("text:News"));
    step(app.wait_for_gone("text:Display name", Duration::from_secs(5)));
    step(app.right_click("id:guide-groups >> text:News"));
    assert!(app.screen().accessibility_state(restore).unwrap().disabled);
    step(app.press("id:menu-panel >> text:Rename group name"));
    step(app.wait_for("text:Display name"));
    step(app.clear("text:News"));
    step(app.type_text("text:Empty restores the provider name", "Generated news"));
    step(app.submit("text:Generated news"));
    step(app.wait_for_gone("text:Display name", Duration::from_secs(5)));
    step(app.wait_for("id:guide-groups >> text:Generated news"));
    step(app.right_click("id:guide-groups >> text:Generated news"));
    assert!(!app.screen().accessibility_state(restore).unwrap().disabled);
    step(app.press("id:menu-panel >> text:Restore group name"));
    step(app.wait_for("id:guide-groups >> text:News"));
    step(app.right_click("id:guide-groups >> text:News"));
    step(app.wait_for("id:menu-panel >> text:Hide group"));
    // The store posts the notice before installing the updated guide policy.
    let installed = iptv_runtime::boundary_delay::hold_next("organization", "installed");
    step(app.press("text:Block group"));
    step(app.wait_for("text:Content blocked"));
    step(app.wait_outside(
        "group block applied to the guide",
        Duration::from_secs(5),
        || installed.is_entered(),
    ));
    installed.release();
    step(app.press_key("right"));
    step(app.press_key("enter"));
    step(app.run_for(Duration::from_millis(500)));
    step(app.wait_for("text:Unblock the group to play this channel."));
    menu(app, "Group options…");
    step(app.wait_for("text:Unblock group"));
    step(app.press("text:Unblock group"));
    step(app.wait_for("text:Content unblocked"));

    menu(app, "Group options…");
    step(app.press("text:Hide group"));
    step(app.wait_for_gone(
        "role:button[Remove Local A from favorites]",
        Duration::from_secs(5),
    ));
    menu(app, "Group options…");
    step(app.press("text:Manage groups"));
    step(app.wait_for("id:organization-row-0 >> text:Hidden"));
    step(app.press("id:organization-row-0"));
    step(app.press("text:Show group"));
    step(app.wait_for("id:organization-row-0 >> text:Visible"));
    step(app.back());

    step(app.press_key("tab"));
    step(app.right_click("id:guide-groups >> text:Sport"));
    step(app.press("id:menu-panel >> text:Reorder group"));
    step(app.wait_for("id:organization-row-1 >> text:Sport"));
    let grip = "id:organization-row-1 >> id:reorder-handle-1";
    step(app.wait_for(grip));
    step(app.drag(grip, point(px(0.0), px(-51.0))));
    step(app.wait_for("id:organization-row-0 >> text:Sport"));
    step(app.press("id:organization-screen >> text:Save"));
    step(app.wait_for_gone("id:organization-screen", Duration::from_secs(5)));
    let store = crate::isolated::open_database(&f.path).unwrap();
    assert_eq!(store.guide_groups(f.source).unwrap()[0].name, "Sport");
    assert!(store.parental_credential().unwrap().is_none());
}

#[test]
fn a_provider_group_named_other_can_be_reordered() {
    let Some(home) = isolated!() else { return };
    let mut fixture = launch_prepared(
        home,
        Settings::new(),
        |path, source| {
            let playlist = format!(
                "{M3U}#EXTINF:-1 group-title=\"Other\",Generated grouped channel\nhttp://example.test/other\n"
            );
            let catalog = iptv_providers::m3u::parse_m3u(&playlist);
            crate::isolated::open_database(path)
                .unwrap()
                .replace_catalog(source, &catalog.groups, &catalog.channels.items, &[], &[])
                .unwrap();
        },
        |_| {},
        |_| {},
    );
    let app = &mut fixture.app;
    step(app.open_guide_groups());
    step(app.long_press("id:guide-groups >> text:Other"));
    step(app.wait_for("id:menu-panel >> text:Reorder group"));
    assert!(
        !app.screen()
            .matches("id:menu-panel >> text:Group settings")
            .unwrap()
    );
}

#[test]
fn a_repeated_notice_keeps_its_full_time_after_the_earlier_one_expires() {
    // A notice shows for 2.5 s of the app's clock.
    const SHOWN: Duration = Duration::from_millis(2_500);
    let notice = "id:app-notice >> text:Content blocked";
    let Some(home) = isolated!() else { return };
    let mut f = start(home, Settings::new());
    let app = &mut f.app;
    group(app, "News");
    menu(app, "Manage blocked channels…");
    step(app.wait_for("id:organization-row-0 >> text:Unblocked"));
    step(app.press_key("enter"));
    step(app.wait_for(notice));
    step(app.wait_for("id:organization-row-0 >> text:Blocked"));
    let first = app.clock().now();
    step(app.run_for(Duration::from_millis(1_000)));
    step(app.press_key("down"));
    let second = app.clock().now();
    step(app.press_key("enter"));
    // The second row changes after the store posts its notice. Keep both
    // notice lifetimes independent of how long those replies take.
    step(app.wait_for("id:organization-row-1 >> text:Blocked"));
    let past_first = first + SHOWN + Duration::from_millis(100);
    let now = app.clock().now();
    assert!(now < past_first);
    step(app.run_for(past_first - now));
    assert!(app.clock().now() < second + SHOWN);
    assert!(
        app.screen().matches(notice).unwrap(),
        "{:?}",
        app.screen().texts()
    );
    step(app.run_for(SHOWN));
    assert!(
        !app.screen().matches(notice).unwrap(),
        "{:?}",
        app.screen().texts()
    );
}

#[test]
fn standalone_group_preferences_apply_to_the_selected_group() {
    let Some(home) = isolated!() else { return };
    let mut fixture = start(home, Settings::new());
    let app = &mut fixture.app;
    group(app, "News");
    step(app.long_press("id:guide-row >> text:/Local B/"));
    step(app.press("id:menu-panel >> text:Remove from favorites"));
    step(app.wait_for("id:guide-row >> text:Local B"));
    let news = "id:guide-groups >> text:News";
    step(app.open_guide_groups());
    step(app.long_press(news));
    step(app.wait_for("id:menu-panel >> role:header[News]"));
    assert!(
        !app.screen()
            .matches("id:menu-panel >> text:Group settings")
            .unwrap()
    );
    step(app.back());
    menu(app, "Group options…");
    step(app.press("id:menu-panel >> text:Group settings"));
    assert_eq!(
        app.panel_texts("menu-panel"),
        [
            "News",
            "Show favorites only: Off",
            "Use external player: Off",
            "Guide time offset: 0:00",
            "Manage groups",
        ]
    );
    step(app.press("id:menu-panel >> text:Show favorites only: Off"));
    step(app.wait_for_gone("id:guide-row >> text:/Local B/", Duration::from_secs(5)));
    menu(app, "Group options…");
    step(app.press("id:menu-panel >> text:Group settings"));
    step(app.press("id:menu-panel >> text:Guide time offset: 0:00"));
    step(app.press_key("right"));
    step(app.wait_for("id:menu-panel >> text:Guide time offset · +0:15"));
    step(app.press("id:menu-panel >> text:Save"));
    step(crate::isolated::wait_outside(
        app,
        "group offset saved",
        Duration::from_secs(5),
        || {
            let store = crate::isolated::open_database(&fixture.path).unwrap();
            let groups = store.groups(fixture.source, None).unwrap();
            groups.into_iter().any(|group| {
                group.name == "News"
                    && store
                        .guide_group_preferences(fixture.source, group.id.as_str())
                        .is_ok_and(|prefs| prefs.favorites_only && prefs.epg_offset_minutes == 15)
            })
        },
    ));
}

#[test]
fn the_empty_guide_group_can_turn_off_favorites_only() {
    let Some(home) = isolated!() else { return };
    let mut fixture = start(home, Settings::new());
    let app = &mut fixture.app;
    group(app, "News");
    for channel in ["Local A", "Local B"] {
        step(app.long_press(&format!("id:guide-channel >> text:{channel}")));
        step(app.press("id:menu-panel >> text:Remove from favorites"));
        step(app.wait_for_gone(
            &format!("role:button[Remove {channel} from favorites]"),
            Duration::from_secs(5),
        ));
    }

    menu(app, "Group options…");
    step(app.press("id:menu-panel >> text:Group settings"));
    step(app.press("id:menu-panel >> text:Show favorites only: Off"));
    step(app.wait_for("text:This group has no channels."));
    let settings = "id:guide-ui >> role:button[Group settings]";
    step(app.wait_for(settings));

    step(app.press_key("right"));
    step(app.press_key("enter"));
    step(app.wait_for("id:menu-panel >> text:Show favorites only: On"));
    step(app.back());
    step(app.press(settings));
    step(app.press("id:menu-panel >> text:Show favorites only: On"));
    step(app.wait_for("id:guide-row >> text:Local A"));
    step(app.wait_for("id:guide-row >> text:Local B"));
    assert!(!app.screen().matches(settings).unwrap());
}

/// The group option is disabled without a player to hand streams to; a
/// player removed after it was chosen plays the channel here and offers to
/// turn the option off. Linux is the headless host that has the handoff.
#[cfg(target_os = "linux")]
#[test]
fn the_external_player_option_needs_a_player_and_falls_back_without_one() {
    let Some(home) = isolated!() else { return };
    let mut fixture = start(home, Settings::new());
    let app = &mut fixture.app;
    let news = "id:guide-groups >> text:News";
    let option = "id:menu-panel >> role:menuitem[/^Use external player:/]";
    let external = |path: &std::path::Path, source, wanted: bool| {
        let store = crate::isolated::open_database(path).unwrap();
        let groups = store.groups(source, None).unwrap();
        groups.into_iter().any(|group| {
            group.name == "News"
                && store
                    .guide_group_preferences(source, group.id.as_str())
                    .is_ok_and(|prefs| prefs.external_player == wanted)
        })
    };

    iptv_app::set_external_player_handler(Some(false));
    group(app, "News");
    menu(app, "Group options…");
    step(app.press("id:menu-panel >> text:Group settings"));
    step(app.wait_for(option));
    assert!(app.screen().accessibility_state(option).unwrap().disabled);
    step(app.back());

    iptv_app::set_external_player_handler(Some(true));
    step(app.back());
    menu(app, "Group options…");
    step(app.press("id:menu-panel >> text:Group settings"));
    let installed = iptv_runtime::boundary_delay::hold_next("organization", "installed");
    step(app.press(option));
    step(app.wait_outside(
        "external player enabled in the guide",
        Duration::from_secs(5),
        || installed.is_entered(),
    ));
    installed.release();
    step(crate::isolated::wait_outside(
        app,
        "external player on",
        Duration::from_secs(5),
        || external(&fixture.path, fixture.source, true),
    ));

    // The player is uninstalled. The option stays while it is on, so it
    // can still be turned off from group options.
    iptv_app::set_external_player_handler(Some(false));
    menu(app, "Group options…");
    step(app.press("id:menu-panel >> text:Group settings"));
    step(app.wait_for(option));
    assert!(!app.screen().accessibility_state(option).unwrap().disabled);
    step(app.back());
    step(app.back());

    step(app.open_guide_groups());
    step(app.press(news));
    step(app.press_key("right"));
    step(app.press_key("enter"));
    step(app.run_for(Duration::from_millis(500)));
    step(app.wait_for("text:No external player is installed, so this channel plays here."));
    step(
        app.wait_outside("the channel playing here", Duration::from_secs(5), || {
            iptv_app::player_has_source(0)
        }),
    );
    let installed = iptv_runtime::boundary_delay::hold_next("organization", "installed");
    step(app.press("id:menu-panel >> text:Turn off external player"));
    step(app.wait_outside(
        "external player disabled in the guide",
        Duration::from_secs(5),
        || installed.is_entered(),
    ));
    installed.release();
    step(crate::isolated::wait_outside(
        app,
        "external player off",
        Duration::from_secs(5),
        || external(&fixture.path, fixture.source, false),
    ));
    step(app.wait_for_gone("text:Turn off external player", Duration::from_secs(5)));
    step(app.press_key("g"));
    group(app, "News");
    menu(app, "Group options…");
    step(app.press("id:menu-panel >> text:Group settings"));
    step(app.wait_for(option));
    assert!(app.screen().accessibility_state(option).unwrap().disabled);
}

#[test]
fn synced_blocked_custom_group_requests_local_pin_setup_and_completes_with_fresh_grant() {
    let Some(home) = isolated!() else { return };
    let mut f = launch_prepared(
        home,
        Settings::new(),
        |path, source| {
            let mut store = crate::isolated::open_database(path).unwrap();
            let blocked = store.create_custom_group(source, "Synced blocked").unwrap();
            let channels = store
                .load_channels(
                    source,
                    &ChannelQuery {
                        scope: ChannelScope::All,
                        ..Default::default()
                    },
                )
                .unwrap();
            store
                .add_to_custom_group(blocked, &channels[0].channel.id)
                .unwrap();
            let target = iptv_core::parental::Target {
                source: source.0,
                kind: iptv_core::parental::ContentKind::Group,
                id: format!("custom:{}", blocked.0),
            };
            // Synced parental_blocks row without a local PIN credential.
            store.set_parental_blocked(&target, true).unwrap();
        },
        |_| {},
        |_| {},
    );
    let app = &mut f.app;
    let enter_pin = |app: &mut crate::headless::Headless| {
        for digit in ["2", "4", "6", "8"] {
            step(app.press(&format!("id:parental-layer >> text:{digit}")));
        }
        step(app.press("id:parental-layer >> text:Continue"));
    };

    // 1) Dismissing PIN setup leaves the custom groups screen closed and the blocked group intact.
    menu(app, "New group…");
    step(app.wait_for("id:parental-layer >> text:Choose a new PIN"));
    step(app.press("id:parental-layer >> text:Cancel"));
    step(app.wait_for_gone(
        "id:parental-layer >> text:Choose a new PIN",
        Duration::from_secs(5),
    ));
    assert!(
        !app.screen().matches("id:custom-groups-screen").unwrap(),
        "dismissed PIN setup must not open custom groups"
    );
    let groups_after_cancel = crate::isolated::open_database(&f.path)
        .unwrap()
        .custom_groups(f.source)
        .unwrap();
    assert_eq!(groups_after_cancel.len(), 1);
    assert_eq!(groups_after_cancel[0].name, "Synced blocked");

    // 2) Completing local PIN setup resumes with a fresh settings grant; subsequent
    //    blocked group delete uses the valid existing grant with no second PIN prompt.
    menu(app, "New group…");
    step(app.wait_for("id:parental-layer >> text:Choose a new PIN"));
    enter_pin(app);
    step(app.wait_for("id:parental-layer >> text:Confirm new PIN"));
    enter_pin(app);
    step(app.wait_for_within(
        "id:parental-layer >> text:Save your recovery code",
        Duration::from_secs(20),
    ));
    step(app.press("id:parental-layer >> text:I saved the code"));
    step(app.wait_for("id:custom-groups-screen >> text:/^Synced blocked/"));
    step(app.press("id:custom-groups-screen >> text:/^Synced blocked/"));
    step(app.wait_for("id:custom-groups-screen >> text:Delete group"));
    step(app.press("id:custom-groups-screen >> text:Delete group"));
    step(app.wait_for("id:custom-groups-screen >> text:Delete group and memberships"));
    step(app.press("id:custom-groups-screen >> text:Delete group and memberships"));
    step(crate::isolated::wait_outside(
        app,
        "synced blocked group deleted after fresh local PIN grant",
        Duration::from_secs(5),
        || {
            crate::isolated::open_database(&f.path)
                .unwrap()
                .custom_groups(f.source)
                .unwrap()
                .is_empty()
        },
    ));
    assert!(
        !app.screen().matches("id:parental-card").unwrap(),
        "valid existing settings grant must not prompt again"
    );
}

#[test]
fn unblocked_custom_group_without_pin_needs_no_prompt() {
    let Some(home) = isolated!() else { return };
    let mut f = launch_prepared(
        home,
        Settings::new(),
        |path, source| {
            let mut store = crate::isolated::open_database(path).unwrap();
            store
                .create_custom_group(source, "Open collection")
                .unwrap();
        },
        |_| {},
        |_| {},
    );
    let app = &mut f.app;
    menu(app, "New group…");
    step(app.wait_for("id:custom-groups-screen >> text:/^Open collection/"));
    assert!(
        !app.screen().matches("id:parental-card").unwrap(),
        "unblocked custom group without PIN must not prompt for PIN setup"
    );
    step(app.press("id:custom-groups-screen >> text:/^Open collection/"));
    step(app.wait_for("id:custom-groups-screen >> text:Delete group"));
    step(app.press("id:custom-groups-screen >> text:Delete group"));
    step(app.wait_for("id:custom-groups-screen >> text:Delete group and memberships"));
    step(app.press("id:custom-groups-screen >> text:Delete group and memberships"));
    step(crate::isolated::wait_outside(
        app,
        "unblocked custom group deleted without PIN",
        Duration::from_secs(5),
        || {
            crate::isolated::open_database(&f.path)
                .unwrap()
                .custom_groups(f.source)
                .unwrap()
                .is_empty()
        },
    ));
}

/// A channel is blocked through its group when the group is blocked and the
/// channel is not blocked itself. The blocking editor says so and refuses to
/// toggle it; the channel menu's Block row reads "Blocked by group" and is
/// disabled (`stores::fakes::menu_rows_tests` has the rows; the last steps
/// here read the row's accessibility name and state).
#[test]
fn a_channel_blocked_through_its_group_reads_blocked_by_group_and_cannot_be_toggled() {
    let Some(home) = isolated!() else { return };
    let mut f = start(home, Settings::new());
    let app = &mut f.app;
    group(app, "News");
    menu(app, "Group options…");
    step(app.press("text:Block group"));
    step(app.wait_for("text:Content blocked"));

    menu(app, "Manage blocked channels…");
    step(app.wait_for("id:organization-row-0 >> text:Blocked by group"));
    step(app.press_key("enter"));
    step(app.wait_for("id:app-notice >> text:This channel is blocked by a group."));
    // Negative check after the refusal was acknowledged: nothing else moves.
    app.assert_quiet(Duration::from_millis(100));
    assert!(
        app.screen()
            .matches("id:organization-row-0 >> text:Blocked by group")
            .unwrap()
    );

    // The channel menu's row says the same and is disabled; its name is the
    // reason.
    step(app.press("id:organization-screen >> text:Close"));
    step(app.wait_for_gone("id:organization-screen", Duration::from_secs(5)));
    open_program_menu(app);
    step(app.press("id:menu-panel >> text:Channel actions…"));
    let row = "id:menu-panel >> role:menuitem[Blocked by group]";
    step(app.wait_for(row));
    let state = app.screen().accessibility_state(row).unwrap();
    assert!(state.disabled, "the row is disabled: {state:?}");
    assert!(
        !app.screen()
            .matches("id:menu-panel >> text:Block channel")
            .unwrap()
    );
}
