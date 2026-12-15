//! A recent search runs again when picked, headless: "new york" typed and
//! searched shows its channels; picked from the recent searches (after
//! Clear, and after closing and opening the screen again) it shows the
//! same matches.
//!
//! Synthetic data only: a playlist picked from a file.

use crate::AppHeadlessExt;
use std::time::Duration;

use crate::headless::Headless;
use nsh_core::picker::PickedFile;
use nsh_core::{ImageData, Size, element::Root, prelude::*};
use nsh_engine::EngineConfig;

const IMPORT: Duration = Duration::from_secs(30);
/// Generous: a loaded machine (an instrumented coverage run) is slow.
const RESULTS: Duration = Duration::from_secs(10);

#[test]
fn a_recent_search_shows_its_matches_again() {
    let Some(_home) = isolated!() else { return };
    let playlist = "#EXTM3U\n\
         #EXTINF:-1 group-title=\"Local\",US : New York Metro\nhttp://stream.example.test/1.m3u8\n\
         #EXTINF:-1 group-title=\"Local\",US : Chicago Lakeside\nhttp://stream.example.test/2.m3u8\n\
         #EXTINF:-1 group-title=\"Local\",US : New Haven\nhttp://stream.example.test/3.m3u8\n";
    let config = EngineConfig {
        viewport: Size::new(px(1920.0), px(1080.0)),
        ..EngineConfig::new(Root::of::<iptv_app::App>())
    };
    let mut app = Headless::start_controlled(config).unwrap();
    app.on_pick(move |_| {
        vec![PickedFile::new(
            "synthetic.m3u",
            "audio/x-mpegurl",
            ImageData::new(playlist.as_bytes().to_vec()),
        )]
    });
    let step = |r: Result<(), String>| r.unwrap_or_else(|e| panic!("{e}"));
    step(app.wait_for("id:wizard-welcome"));
    step(app.press("id:wizard-welcome-add"));
    step(app.press("id:wizard-source-type"));
    step(app.wait_for("text:Playlist file"));
    step(app.press("text:Playlist file"));
    step(app.wait_for("text:Choose a file…"));
    step(app.press("text:Choose a file…"));
    step(app.wait_for("text:synthetic.m3u"));
    step(app.press("text:Add playlist"));
    step(app.wait_for_import("text:Playlist added"));
    step(app.press("text:Watch"));
    step(app.wait_for_within("text:US : Chicago Lakeside", IMPORT));

    // Typed and searched: its channel, not the others.
    open_search(&mut app);
    step(app.wait_for("text:No recent searches yet"));
    step(app.type_text("id:search-field", "new york"));
    // SearchStore debounces edits for 200 ms before starting the worker.
    step(app.run_for(Duration::from_millis(200)));
    step(app.wait_for_within("text:1   US : New York Metro", RESULTS));
    step(app.press_key("enter"));

    // Cleared: the recent search, picked, searches again.
    step(app.press("text:Clear"));
    step(app.wait_for("text:Recent searches"));
    step(app.press("text:new york"));
    step(app.run_for(Duration::from_millis(200)));
    step(app.wait_for_within("text:1   US : New York Metro", RESULTS));

    // Closed and opened again: the saved recent search does too.
    step(app.press("text:Close"));
    step(app.wait_for_gone("text:Recent searches", Duration::from_secs(2)));
    open_search(&mut app);
    step(app.wait_for("text:Recent searches"));
    step(app.press("text:new york"));
    step(app.run_for(Duration::from_millis(200)));
    step(app.wait_for_within("text:1   US : New York Metro", RESULTS));
}

/// The rail's Search, from the guide.
fn open_search(app: &mut Headless) {
    let step = |r: Result<(), String>| r.unwrap_or_else(|e| panic!("{e}"));
    step(app.open_guide_groups());
    step(app.press_key("left"));
    step(app.press_key("left"));
    step(app.wait_for("text:Search >> nth=0"));
    step(app.press("text:Search >> nth=0"));
}

/// Recent searches an older build kept in a plaintext file move into the
/// encrypted store once: the file is deleted, the store holds them (not
/// as plaintext), and they are there after a restart.
#[test]
fn an_old_history_file_moves_into_the_store() {
    let Some(home) = isolated!() else { return };
    let data = home.data_dir();
    std::fs::create_dir_all(&data).unwrap();
    let legacy = data.join("search-history.json");
    std::fs::write(&legacy, r#"["synthetic legacy query"]"#).unwrap();
    let playlist = "#EXTM3U\n\
         #EXTINF:-1 group-title=\"Local\",US : New York Metro\nhttp://stream.example.test/1.m3u8\n";
    let start = || {
        Headless::start_controlled(EngineConfig {
            viewport: Size::new(px(1920.0), px(1080.0)),
            ..EngineConfig::new(Root::of::<iptv_app::App>())
        })
        .unwrap()
    };
    let step = |r: Result<(), String>| r.unwrap_or_else(|e| panic!("{e}"));
    let mut app = start();
    app.on_pick(move |_| {
        vec![PickedFile::new(
            "synthetic.m3u",
            "audio/x-mpegurl",
            ImageData::new(playlist.as_bytes().to_vec()),
        )]
    });
    step(app.wait_for("id:wizard-welcome"));
    step(app.press("id:wizard-welcome-add"));
    step(app.press("id:wizard-source-type"));
    step(app.wait_for("text:Playlist file"));
    step(app.press("text:Playlist file"));
    step(app.wait_for("text:Choose a file…"));
    step(app.press("text:Choose a file…"));
    step(app.wait_for("text:synthetic.m3u"));
    step(app.press("text:Add playlist"));
    step(app.wait_for_import("text:Playlist added"));
    step(app.press("text:Watch"));
    step(app.wait_for_within("text:US : New York Metro", IMPORT));
    open_search(&mut app);
    step(app.wait_for("text:synthetic legacy query"));
    assert!(!legacy.exists(), "the plaintext file is deleted");
    step(app.type_text("id:search-field", "metro"));
    step(app.run_for(Duration::from_millis(200)));
    step(app.wait_for_within("text:1   US : New York Metro", RESULTS));
    step(app.press_key("enter"));
    step(app.press("text:Close"));
    drop(app);

    for name in ["iptv.sqlite", "iptv.sqlite-wal"] {
        // The WAL can disappear after a checkpoint. The main database must exist.
        let bytes = match std::fs::read(data.join(name)) {
            Ok(bytes) => bytes,
            Err(error)
                if name == "iptv.sqlite-wal" && error.kind() == std::io::ErrorKind::NotFound =>
            {
                continue;
            }
            Err(error) => panic!("could not inspect {name}: {error}"),
        };
        if name == "iptv.sqlite" {
            assert!(!bytes.is_empty(), "the migrated database is empty");
        }
        assert!(
            !bytes
                .windows(b"synthetic legacy query".len())
                .any(|w| w == b"synthetic legacy query"),
            "{name} is encrypted"
        );
    }
    let mut app = start();
    step(app.wait_for_within("text:US : New York Metro", IMPORT));
    open_search(&mut app);
    step(app.wait_for("text:metro"));
    step(app.wait_for("text:synthetic legacy query"));
    assert!(!legacy.exists());
}

#[test]
fn keyboard_search_keeps_the_editor_and_reaches_named_results_at_narrow_width() {
    use crate::personalization::{self, step};
    use iptv_settings::Settings;
    use nsh_core::platform::Idiom;

    let Some(home) = isolated!() else { return };
    let mut fixture = personalization::start(home, Settings::new());
    let app = &mut fixture.app;
    step(app.set_environment("desktop layout", |env| env.idiom = Idiom::Desktop));
    step(app.press_key("mod+f"));
    step(app.wait_for("id:search-field"));

    // Native Return on an empty query must leave the same field editable.
    step(app.press_key("enter"));
    for key in ["l", "o", "c", "a", "l"] {
        step(app.press_key(key));
    }
    step(app.run_for(Duration::from_millis(200)));
    step(app.wait_for("id:search-screen >> role:button[/Local A/]"));
    let field = |app: &Headless| {
        app.screen()
            .layout_nodes()
            .into_iter()
            .find(|node| node.test_id.as_deref() == Some("search-field"))
            .unwrap()
    };
    let wide = field(app);
    step(app.set_viewport(Size::new(px(320.0), px(540.0))));
    let narrow = field(app);
    assert_eq!(wide.id, narrow.id, "resizing keeps the native editor");
    assert!(narrow.bounds.origin.y > wide.bounds.origin.y);
    assert!(narrow.bounds.size.width > px(220.0));
    step(app.wait_for("role:button[/^Clear$/]"));
    step(app.wait_for("role:button[/^Close$/]"));

    step(app.press_key("space"));
    step(app.press_key("z"));
    step(app.run_for(Duration::from_millis(200)));
    step(app.wait_for("text:Nothing found for “local z”"));
    let status = app
        .screen()
        .layout_nodes()
        .into_iter()
        .find(|node| {
            node.text
                .as_ref()
                .is_some_and(|t| t.text.text == "Nothing found for “local z”")
        })
        .unwrap();
    assert!(
        status.bounds.size.width > px(120.0),
        "status has room below the tabs"
    );
    step(app.wait_for("text:Edit the query or choose Clear"));
    step(app.press_key("enter"));
    step(app.wait_for("text:Enter edit query   Esc close"));
    step(app.press_key("enter"));
    step(app.press_key("backspace"));
    step(app.run_for(Duration::from_millis(200)));
    step(app.wait_for("id:search-screen >> role:button[/Local A/]"));

    // Result selection via Return exposes the state on the named action.
    step(app.press_key("enter"));
    let first = "id:search-screen >> role:button[/Local A/]";
    assert!(app.screen().accessibility_state(first).unwrap().selected);
    step(app.press_key("down"));
    let second = "id:search-screen >> role:button[/Local B/]";
    assert!(app.screen().accessibility_state(second).unwrap().selected);
    assert!(!app.screen().accessibility_state(first).unwrap().selected);
    step(app.press_key("enter"));
    step(app.wait_for_gone("id:search-screen", RESULTS));
}
