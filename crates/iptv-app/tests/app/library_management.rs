//! Synthetic end-to-end editing; all storage is inside a temporary HOME.
use crate::AppHeadlessExt;
use crate::headless::Headless;
use iptv_providers::{
    SecretUrl,
    model::{M3uSourceConfig, Source, SourceConfig},
};
use iptv_store_sqlite::{ChannelQuery, SourcePolicy};
use nsh_core::{Size, element::Root, prelude::*};
use nsh_engine::EngineConfig;
use std::time::Duration;

const PLAYLIST: &str = "#EXTM3U\n\
                        #EXTINF:-1 group-title=\"News\",Local A\n\
                        http://stream.example.test/a\n\
                        #EXTINF:-1 group-title=\"News\",Local B\n\
                        http://stream.example.test/b\n\
                        #EXTINF:-1 group-title=\"Sport\",Local C\n\
                        http://stream.example.test/c\n";
#[track_caller]
fn step(result: Result<(), String>) {
    if let Err(error) = result {
        panic!("{error}")
    }
}
fn rail(app: &mut Headless) {
    step(app.open_guide_groups());
    step(app.press_key("left"));
    step(app.press_key("left"));
}
// Use remote navigation for actions beyond the visible portion of the sheet.
fn open_edit(app: &mut Headless, row: usize, label: &str, index: usize) {
    step(app.press(&format!("id:organization-row-{row}")));
    for _ in 0..index {
        step(app.press_key("down"));
    }
    step(app.wait_for(&format!("text:{label}")));
    step(app.press_key("enter"));
}
/// A saved edit closes its sheet only after the store write and the reload
/// of the rows. Until then the database may hold the old state, and the
/// editor ignores the next edit.
fn wait_edit_done(app: &mut Headless, label: &str) {
    step(app.wait_for_gone(&format!("text:{label}"), Duration::from_secs(5)));
}
fn edit(app: &mut Headless, row: usize, label: &str, index: usize) {
    open_edit(app, row, label, index);
    wait_edit_done(app, label);
}
fn choose(app: &mut Headless, label: &str) {
    step(app.wait_for(&format!("text:{label}")));
    step(app.press(&format!("text:{label}")));
    wait_edit_done(app, label);
}
/// "Hide all" and "Show all" ask first.
fn edit_all(app: &mut Headless, label: &str, index: usize) {
    open_edit(app, 0, label, index);
    step(app.wait_for("text:Confirm"));
    step(app.press("text:Confirm"));
    wait_edit_done(app, label);
}
fn submit_name(app: &mut Headless, field: &str) {
    step(app.submit(field));
    // The durable rename commits before the async item reload dismisses this
    // modal. A row visible underneath it is not yet available for another edit.
    step(app.wait_for_gone("text:Display name", Duration::from_secs(5)));
}
fn channels(path: &std::path::Path, source: iptv_store_sqlite::SourceId) -> Vec<String> {
    crate::isolated::open_database(path)
        .unwrap()
        .load_channels(source, &ChannelQuery::default())
        .unwrap()
        .into_iter()
        .map(|r| r.name)
        .collect()
}
fn read_bindings(dir: &std::path::Path) -> Vec<iptv_settings::KeyBinding> {
    let text = std::fs::read_to_string(dir.join("settings.json")).unwrap();
    let (settings, _) = iptv_settings::Settings::from_json(&text).unwrap();
    settings.key_bindings(
        iptv_settings::keys::KEY_OVERRIDES,
        &iptv_settings::Target::Global,
    )
}

fn saved_bindings(
    app: &mut Headless,
    dir: &std::path::Path,
    expected: impl Fn(&[iptv_settings::KeyBinding]) -> bool,
) -> Vec<iptv_settings::KeyBinding> {
    let settings_path = dir.join("settings.json");
    step(app.wait_outside(
        "settings reach the expected durable state",
        Duration::from_secs(60),
        || {
            let Ok(text) = std::fs::read_to_string(&settings_path) else {
                return false;
            };
            let Ok((settings, report)) = iptv_settings::Settings::from_json(&text) else {
                return false;
            };
            report.is_clean()
                && expected(&settings.key_bindings(
                    iptv_settings::keys::KEY_OVERRIDES,
                    &iptv_settings::Target::Global,
                ))
        },
    ));
    read_bindings(dir)
}
#[test]
fn organization_playlist_policies_and_remote_bindings_are_editable_and_persisted() {
    fn here() {}
    // A D-pad's report (Android's observer simulated): the remote's
    // bindings, with every remote key (#280).
    let Some(home) = crate::isolated::run_with_env(
        std::any::type_name_of_val(&here),
        &[("IPTV_TEST_DEVICE_SIGNALS", "1")],
    ) else {
        return;
    };
    let dir = crate::isolated::data_dir(home.path());
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("iptv.sqlite");
    let playlist_path = home.path().join("synthetic.m3u");
    std::fs::write(&playlist_path, PLAYLIST).unwrap();
    let m = iptv_providers::m3u::parse_m3u(PLAYLIST);
    let mut store = crate::isolated::open_database(&path).unwrap();
    let source = store
        .add_source(&Source {
            name: "Synthetic library".into(),
            config: SourceConfig::M3u(M3uSourceConfig {
                location: SecretUrl::new(playlist_path.to_string_lossy()),
                user_agent: None,
                referrer: None,
                origin: None,
            }),
        })
        .unwrap();
    store
        .replace_catalog(source, &m.groups, &m.channels.items, &[], &[])
        .unwrap();
    store
        .set_source_policy(
            source,
            SourcePolicy {
                refresh_on_start: false,
                ..Default::default()
            },
        )
        .unwrap();
    drop(store);
    let mut app = Headless::start_controlled(EngineConfig {
        viewport: Size::new(px(1920.0), px(1080.0)),
        ..EngineConfig::new(Root::of::<iptv_app::App>())
    })
    .unwrap();
    step(app.wait_for_within("text:Local A", Duration::from_secs(60)));
    step(app.open_playlist_actions("Synthetic library"));
    // Channel editor is available by remote; hidden items remain in this manager.
    // The fixture is a saved copy, whose actions start with "Locate file…".
    for _ in 0..7 {
        step(app.press_key("down"));
    }
    step(app.press_key("enter"));
    step(app.wait_for("text:Organize channels"));
    step(app.wait_for("id:organization-row-0"));
    step(app.press("id:organization-row-0"));
    choose(&mut app, "Hide channel");
    assert!(
        crate::isolated::open_database(&path)
            .unwrap()
            .load_channels(
                source,
                &ChannelQuery {
                    include_hidden: true,
                    ..Default::default()
                }
            )
            .unwrap()[0]
            .hidden
    );
    step(app.press("id:organization-row-0"));
    choose(&mut app, "Show channel");
    step(app.wait_for("id:organization-row-2"));
    step(app.press("id:organization-row-2"));
    choose(&mut app, "Move to first");
    assert_eq!(
        crate::isolated::open_database(&path)
            .unwrap()
            .load_channels(source, &ChannelQuery::default())
            .unwrap()[0]
            .name,
        "Local C"
    );
    // Rename, cancel and reset change overlays without changing provider identity.
    open_edit(&mut app, 0, "Rename", 3);
    step(app.clear("text:Local C"));
    step(app.type_text("text:Empty restores the provider name", "Renamed C"));
    submit_name(&mut app, "text:Renamed C");
    assert_eq!(channels(&path, source)[0], "Renamed C");
    open_edit(&mut app, 0, "Rename", 3);
    step(app.type_text("text:Renamed C", " unsaved"));
    step(app.back());
    assert_eq!(channels(&path, source)[0], "Renamed C");
    step(app.back());
    open_edit(&mut app, 0, "Rename", 3);
    step(app.type_text("text:Renamed C", " discarded"));
    step(app.wait_for("text:Cancel"));
    step(app.press("text:Cancel"));
    assert_eq!(channels(&path, source)[0], "Renamed C");
    step(app.back());
    open_edit(&mut app, 0, "Rename", 3);
    step(app.clear("text:Renamed C"));
    submit_name(&mut app, "text:Empty restores the provider name");
    assert_eq!(channels(&path, source)[0], "Local C");
    edit(&mut app, 0, "Use provider name", 4);
    assert_eq!(channels(&path, source)[0], "Local C");
    // Moving the first row earlier changes nothing and writes nothing (decision
    // 27), so it has no completion to wait for; the store test
    // `an_edge_move_is_a_no_op_with_no_write_in_every_list` pins it.
    edit(&mut app, 0, "Move to last", 8);
    assert_eq!(channels(&path, source)[2], "Local C");
    edit(&mut app, 2, "Move earlier", 5);
    assert_eq!(channels(&path, source)[1], "Local C");
    edit(&mut app, 1, "Move later", 6);
    assert_eq!(channels(&path, source)[2], "Local C");
    edit(&mut app, 2, "Restore provider order", 9);
    assert_eq!(channels(&path, source), ["Local A", "Local B", "Local C"]);
    // Bulk selection preserves the unselected channel; hiding everything remains recoverable.
    edit(&mut app, 0, "Select / deselect for bulk visibility", 10);
    edit(&mut app, 1, "Select / deselect for bulk visibility", 10);
    edit(&mut app, 0, "Hide selected", 11);
    assert_eq!(channels(&path, source), ["Local C"]);
    edit(&mut app, 0, "Show selected", 12);
    assert_eq!(channels(&path, source).len(), 3);
    edit(&mut app, 0, "Select / deselect for bulk visibility", 10);
    edit_all(&mut app, "Hide all", 13);
    assert!(channels(&path, source).is_empty());
    assert!(app.screen().matches("id:organization-row-2").unwrap());
    edit_all(&mut app, "Show all", 14);
    assert_eq!(channels(&path, source).len(), 3);
    step(app.back());
    step(app.wait_for_gone("id:organization-screen", Duration::from_secs(2)));
    // Group editor uses stable provider identities and supports recovery too.
    step(app.press_key("down"));
    step(app.press_key("enter"));
    step(app.wait_for("text:Organize groups"));
    step(app.wait_for("id:organization-row-0"));
    step(app.press("id:organization-row-0"));
    choose(&mut app, "Hide group");
    assert!(
        crate::isolated::open_database(&path)
            .unwrap()
            .library_groups(source)
            .unwrap()[0]
            .hidden
    );
    step(app.press("id:organization-row-0"));
    choose(&mut app, "Show group");
    open_edit(&mut app, 0, "Rename", 6);
    step(app.clear("text:News"));
    step(app.type_text("text:Empty restores the provider name", "Local news"));
    submit_name(&mut app, "text:Local news");
    assert_eq!(
        crate::isolated::open_database(&path)
            .unwrap()
            .library_groups(source)
            .unwrap()[0]
            .name,
        "Local news"
    );
    edit(&mut app, 0, "Use provider name", 7);
    edit(&mut app, 0, "Move to last", 11);
    assert_eq!(
        crate::isolated::open_database(&path)
            .unwrap()
            .library_groups(source)
            .unwrap()[1]
            .name,
        "News"
    );
    edit(&mut app, 1, "Move earlier", 8);
    edit(&mut app, 0, "Move later", 9);
    edit(&mut app, 1, "Move to first", 10);
    edit(&mut app, 0, "Restore provider order", 12);
    edit_all(&mut app, "Hide all", 16);
    assert!(
        crate::isolated::open_database(&path)
            .unwrap()
            .library_groups(source)
            .unwrap()
            .iter()
            .all(|g| g.hidden)
    );
    edit_all(&mut app, "Show all", 17);
    step(app.press("id:organization-screen >> text:Close"));
    // Back to actions, refresh interval and startup setting are persisted.
    for _ in 0..3 {
        step(app.press_key("up"));
    }
    step(app.press_key("enter"));
    // Enter queues the store write. Wait for the saved row to appear.
    step(app.wait_for("text:Automatic refresh: every hour"));
    assert_eq!(
        crate::isolated::open_database(&path)
            .unwrap()
            .source_policy(source)
            .unwrap()
            .refresh_seconds,
        3600
    );
    step(app.press_key("down"));
    step(app.press_key("enter"));
    step(app.wait_for("text:Refresh on startup: Yes"));
    assert!(
        crate::isolated::open_database(&path)
            .unwrap()
            .source_policy(source)
            .unwrap()
            .refresh_on_start
    );
    step(app.press_key("up"));
    step(app.press_key("up"));
    step(app.press_key("enter"));
    step(app.wait_outside(
        "source hidden in the database",
        Duration::from_secs(60),
        || {
            !crate::isolated::open_database(&path)
                .unwrap()
                .source_policy(source)
                .unwrap()
                .enabled
        },
    ));
    step(app.back());
    let checkbox = "id:settings-content >> role:checkbox[/^Synthetic library · /]";
    if let Err(error) = app.press(checkbox) {
        panic!("{error}\n{}", playlists_sheet_state(&app));
    }
    step(app.wait_outside(
        "source restored by Settings",
        Duration::from_secs(60),
        || {
            crate::isolated::open_database(&path)
                .unwrap()
                .source_policy(source)
                .unwrap()
                .enabled
        },
    ));
    step(app.open_playlist_actions("Synthetic library"));
    step(app.press_key("enter"));
    step(app.close_settings());
    step(app.wait_for_within("text:Local A", Duration::from_secs(60)));
    crate::device_signals::report(&mut app, "tv", false, true);
    rail(&mut app);
    step(app.press("text:Settings >> nth=0"));
    step(app.wait_for("text:Remote control"));
    step(app.press("text:Remote control"));
    step(app.wait_for("text:Edit remote bindings"));
    step(app.press("text:Edit remote bindings"));
    step(app.wait_for("text:Remote bindings"));
    step(app.press("id:remote-Action")); // Toggle favorite -> Nothing.
    step(app.wait_for("id:remote-Save"));
    step(app.press("id:remote-Save"));
    step(app.wait_for("text:/^Currently: .* · custom binding$/"));
    let bindings = saved_bindings(&mut app, &dir, |bindings| bindings.len() == 1);
    assert_eq!(bindings.len(), 1);
    assert_eq!(bindings[0].action, "ignore");
    // Replacing the same key requires confirmation; Back keeps the previous value.
    step(app.press("id:remote-Action"));
    step(app.wait_for("id:remote-Save"));
    step(app.press("id:remote-Save"));
    step(app.wait_for("text:Replace the existing binding?"));
    step(app.back());
    step(app.wait_for_gone("text:Replace the existing binding?", Duration::from_secs(2)));
    step(app.press("id:remote-Clear"));
    step(app.wait_for("text:/^Currently: .* · default binding$/"));
    assert!(saved_bindings(&mut app, &dir, |bindings| bindings.is_empty()).is_empty());
    // Separate contexts/presses, physical capture, accepted replacement, and reset confirmation.
    step(app.press("id:remote-Save"));
    step(app.wait_for("text:/^Currently: .* · custom binding$/"));
    assert_eq!(
        saved_bindings(&mut app, &dir, |bindings| bindings.len() == 1).len(),
        1
    );
    // A hold is offered only where keys report their release
    // (`keyboard_remote_settings` binds one): not this desktop's.
    step(app.press("id:remote-Context"));
    assert!(!app.screen().matches("id:remote-Press").unwrap());
    step(app.wait_for("id:remote-Capture"));
    step(app.press("id:remote-Capture"));
    step(app.press_remote(nsh_tv::RemoteKey::Green));
    step(app.wait_for("text:Key: Green"));
    // A quiet headless batch does not acknowledge a queued settings action.
    // Observe the captured key's unsaved state, then its optimistic saved
    // marker, and separately wait for the durable file publication.
    step(app.wait_for("text:/^Currently: .* · default binding$/"));
    step(app.press("id:remote-Save"));
    step(app.wait_for("text:/^Currently: .* · custom binding$/"));
    let saved = saved_bindings(&mut app, &dir, |bindings| bindings.len() == 2);
    assert_eq!(saved.len(), 2);
    assert!(saved.iter().any(|b| b.context.as_deref() == Some("groups")
        && b.key == "green"
        && b.press == iptv_settings::PressKind::Short));
    step(app.press("id:remote-Capture"));
    step(app.press_remote(nsh_tv::RemoteKey::Back)); // Android then delivers its platform Back event.
    step(app.back());
    assert!(app.screen().matches("text:Remote bindings").unwrap());
    assert_eq!(read_bindings(&dir), saved);
    step(app.press("id:remote-Action"));
    step(app.wait_for("id:remote-Save"));
    step(app.press("id:remote-Save"));
    step(app.wait_for("text:Replace the existing binding?"));
    step(app.press_key("left"));
    step(app.press_key("enter"));
    // Replacement keeps the custom marker, so observe the confirmation closing
    // after save(), then observe the new action's file publication.
    step(app.wait_for_gone("text:Replace the existing binding?", Duration::from_secs(2)));
    let replaced = saved_bindings(&mut app, &dir, |bindings| {
        bindings.len() == 2
            && bindings
                .iter()
                .any(|b| b.key == "green" && b.action == "move_down")
    });
    assert_eq!(replaced.len(), 2);
    assert!(
        replaced
            .iter()
            .any(|b| b.key == "green" && b.action == "move_down")
    );
    step(app.press("id:remote-Reset"));
    step(app.wait_for("text:Restore all defaults?"));
    step(app.press("text:Cancel"));
    step(app.wait_for_gone("text:Restore all defaults?", Duration::from_secs(2)));
    assert_eq!(read_bindings(&dir).len(), 2);
    step(app.press("id:remote-Reset"));
    step(app.wait_for("text:Restore all defaults?"));
    step(app.press_key("up"));
    step(app.press_key("enter"));
    step(app.wait_for_gone("text:Restore all defaults?", Duration::from_secs(2)));
    step(app.wait_for("text:/^Currently: .* · default binding$/"));
    assert!(saved_bindings(&mut app, &dir, |bindings| bindings.is_empty()).is_empty());
    // Back closes the editor; reopening starts a fresh draft with defaults intact.
    step(app.back());
    step(app.wait_for_gone("id:remote-editor-screen", Duration::from_secs(2)));
    step(app.press("text:Edit remote bindings"));
    step(app.wait_for("id:remote-Key"));
    step(app.press("id:remote-Key"));
    step(app.wait_for("text:Key: Green"));
    step(app.press_key("left"));
    step(app.wait_for("text:Key: Red"));
    // The edited map must act immediately, rather than merely being serialized.
    for _ in 0..50 {
        if app.screen().matches("text:Action: Search").unwrap() {
            break;
        }
        step(app.press("id:remote-Action"));
    }
    step(app.wait_for("text:Action: Search"));
    step(app.press("id:remote-Save"));
    step(app.wait_for("text:/^Currently: .* · custom binding$/"));
    let bindings = saved_bindings(&mut app, &dir, |bindings| {
        bindings.len() == 1 && bindings[0].action == "open_search"
    });
    assert_eq!(bindings[0].action, "open_search");
    step(app.press("id:remote-editor-screen >> text:Close"));
    step(app.back());
    step(app.back());
    step(app.wait_for("role:grid[All channels]"));
    step(app.open_guide_groups());
    step(app.press_key("right"));
    step(app.press_remote(nsh_tv::RemoteKey::Red));
    step(app.wait_for("id:search-field"));
}

/// What the playlists sheet is, for a failure message: after Back the sheet
/// should be gone, and when it is not, which of its states it was stuck in
/// tells the suspects apart (flake in #1201's CI run 50245611328: the sheet
/// stayed on its list after Back, "Disabled" already shown).
///
/// - origin: `id:playlists-task` is mounted only for a sheet opened for one
///   task (`Origin::Task`); `id:playlists-screen` is the sheet opened as
///   Settings' picker (`Origin::SettingsPicker`) or from the guide.
/// - layer: the sheet's hint line names it (`playlists_words::hint`).
/// - notice: its text, when one is shown.
fn playlists_sheet_state(app: &Headless) -> String {
    let screen = app.screen();
    let on = |selector: &str| screen.matches(selector).unwrap_or(false);
    let origin = match (on("id:playlists-task"), on("id:playlists-screen")) {
        (true, false) => "Task (opened for one task)",
        (false, true) => "not a task (Settings picker or full screen)",
        (true, true) => "both a task sheet and a full screen",
        (false, false) => "none mounted: the sheet is closed",
    };
    let layer = [
        ("text:/Back close the sheet/", "Actions"),
        ("text:/OK actions +Back close/", "List"),
        ("text:/Back keep it/", "Confirm"),
        ("text:/Back leave unchanged/", "Details"),
        (
            "text:/Tap a playlist for what you can do/",
            "unknown (keys hidden)",
        ),
    ]
    .into_iter()
    .find_map(|(selector, name)| on(selector).then_some(name))
    .unwrap_or("no sheet hint on screen");
    let notice = [
        ("text:/A playlist needs a name/", "NameEmpty"),
        ("text:/Nothing was changed/", "Unchanged"),
    ]
    .into_iter()
    .find_map(|(selector, name)| on(selector).then_some(name))
    .unwrap_or("none");
    format!(
        "playlists sheet at the failure: origin = {origin}; layer = {layer}; notice = {notice}; \
         settings screen mounted = {}; organization screen mounted = {}",
        on("id:settings-screen"),
        on("id:organization-screen"),
    )
}
