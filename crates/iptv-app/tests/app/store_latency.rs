//! Real SQLCipher write contention must not delay guide input or rendering.
//! All 10,000 channels and seven days of programs are generated locally.
use crate::headless::Headless;
use nsh_core::{ImageData, Size, element::Root, picker::PickedFile, prelude::*};
use nsh_engine::EngineConfig;
use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// The app on a generated 10,000-channel playlist with seven days of
/// programs, on the guide.
fn ten_thousand_channels(home: &crate::isolated::Home) -> Headless {
    crate::performance::prepare(home);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let guide_path = home.path().join("synthetic-guide.xml");
    let mut guide = String::from("<tv>");
    let mut playlist = format!("#EXTM3U url-tvg=\"{}\"\n", guide_path.display());
    for channel in 1..=10_000 {
        playlist.push_str(&format!("#EXTINF:-1 tvg-id=\"c{channel}\" group-title=\"Synthetic\",Channel {channel:05}\nhttp://stream.example.test/{channel}\n"));
        guide.push_str(&format!(
            "<channel id=\"c{channel}\"><display-name>Channel {channel:05}</display-name></channel>"
        ));
        for day in -3..4 {
            let start = now - 3600 + day * 86400;
            guide.push_str(&format!(
                "<programme channel=\"c{channel}\" start=\"{}\" stop=\"{}\">\
                 <title>Synthetic day {day}</title></programme>",
                iptv_epg::format_xmltv_time(start),
                iptv_epg::format_xmltv_time(start + 86400)
            ));
        }
    }
    guide.push_str("</tv>");
    std::fs::write(guide_path, guide).unwrap();
    let mut app = Headless::start_controlled(EngineConfig {
        viewport: Size::new(px(1280.0), px(720.0)),
        ..EngineConfig::new(Root::of::<iptv_app::App>())
    })
    .unwrap();
    app.on_pick(move |_| {
        vec![PickedFile::new(
            "synthetic.m3u",
            "audio/x-mpegurl",
            ImageData::new(playlist.as_bytes().to_vec()),
        )]
    });
    app.wait_for("id:wizard-welcome").unwrap();
    app.press("id:wizard-welcome-add").unwrap();
    app.press("id:wizard-source-type").unwrap();
    app.wait_for("text:Playlist file").unwrap();
    app.press("text:Playlist file").unwrap();
    app.wait_for("text:Choose a file…").unwrap();
    app.press("text:Choose a file…").unwrap();
    // The picker returns asynchronously; wait until its result has reached
    // the wizard before submitting the form.
    app.wait_for("text:synthetic.m3u").unwrap();
    app.press("text:Add playlist").unwrap();
    app.run_until(
        "large playlist imported",
        Duration::from_secs(120),
        |screen| screen.matches("text:Playlist added").unwrap(),
    )
    .unwrap();
    app.press("text:Watch").unwrap();
    app.wait_for_within("text:Synthetic day 0", Duration::from_secs(120))
        .unwrap();
    app
}

/// Another connection holding SQLite's write lock, as a long publish does.
pub(super) fn hold_writer(home: &crate::isolated::Home) -> rusqlite::Connection {
    let path = home.data_dir().join("iptv.sqlite");
    let lock = rusqlite::Connection::open(&path).unwrap();
    lock.pragma_update(None, "key", format!("x'{}'", "54".repeat(32)))
        .unwrap();
    lock.execute_batch("BEGIN IMMEDIATE").unwrap();
    lock
}

#[test]
#[ignore = "tools/check.sh runs this large locked-writer fixture separately"]
fn guide_input_stays_under_budget_while_the_database_writer_is_locked() {
    let Some(home) = isolated!() else { return };
    let mut app = ten_thousand_channels(&home);
    for _ in 0..40 {
        app.press_key("down").unwrap();
    }

    // Let the guide header settle after the held-key burst, including
    // its deferred program description lookup in the work counters.
    let settle = Duration::from_millis(160);
    app.run_for(settle).unwrap();
    let lock = hold_writer(&home);
    // This action queues a real database write while the other connection owns
    // SQLite's writer lock. The UI change and later navigation must still render.
    app.press_key("m").unwrap();
    app.wait_for("text:Add to favorites").unwrap();
    app.press("text:Add to favorites").unwrap();
    let before: i64 = lock
        .query_row("SELECT count(*) FROM favorites", [], |row| row.get(0))
        .unwrap();
    assert_eq!(before, 0, "the pending write cannot pass the held lock");
    let empty_cells: HashSet<_> = app
        .screen()
        .layout_nodes()
        .into_iter()
        .filter(|node| node.hidden && node.test_id.as_deref() == Some("guide-program"))
        .map(|node| node.id)
        .collect();
    assert!(!empty_cells.is_empty(), "the sparse guide has unused slots");
    let timing = Arc::new(Mutex::new((None::<Instant>, None::<Duration>, 0_usize)));
    let observed = timing.clone();
    app.observe(move |step, batch| {
        if step.contains("keyboard.press(down)") {
            let restyled = batch.items.iter().filter(|item| matches!(item,
                nsh_core::MountItem::ViewStyle { id, style } if style.hidden && empty_cells.contains(id)
            )).count();
            observed.lock().unwrap().2 += restyled;
        }
        if step.contains("keyboard.press(down)") && batch.items.iter().any(|item| matches!(item, nsh_core::MountItem::Text { text, .. } if text.text.starts_with("keys "))) {
            let mut timing = observed.lock().unwrap();
            if timing.1.is_none() { timing.1 = timing.0.map(|start| start.elapsed()); }
        }
    });
    let reads = iptv_app::store_reads();
    let opens = iptv_app::player_opens(0);
    let mut journey = crate::performance::Sample::start("busy-guide", 0);
    let mut maximum = Duration::ZERO;
    let mut restyled_empty = 0;
    for _ in 0..24 {
        *timing.lock().unwrap() = (Some(Instant::now()), None, 0);
        app.press_key("down").unwrap();
        let elapsed = timing
            .lock()
            .unwrap()
            .1
            .expect("navigation produced a mounted frame");
        maximum = maximum.max(elapsed);
        restyled_empty += timing.lock().unwrap().2;
    }
    let at_us = journey.elapsed();
    // The writer was locked for every press above: had any of them waited
    // for it, the favorite could not still be pending.
    let pending: i64 = lock
        .query_row("SELECT count(*) FROM favorites", [], |row| row.get(0))
        .unwrap();
    assert_eq!(pending, 0, "the writer stayed locked during navigation");

    app.run_for(settle).unwrap();
    journey.observe("key_to_mounted_frame_max_us", maximum.as_micros() as u64);
    journey.finish_at(
        "navigation-mounted",
        0,
        at_us,
        iptv_app::store_reads() - reads,
        iptv_app::player_opens(0) - opens,
    );
    lock.execute_batch("ROLLBACK").unwrap();
    eprintln!(
        "10k channels / 7 days, held SQLite writer: maximum key-to-mounted-frame {maximum:?}; \
         unused program slots restyled {restyled_empty}"
    );
    assert_eq!(
        restyled_empty, 0,
        "navigation must not restyle unused slots"
    );
    // Input that waited for the locked writer would take at least SQLite's
    // busy timeout (5 s). This bound sits far above runner noise (observed
    // up to ~90 ms on macOS) and far below that wait, so it detects waiting
    // without depending on the runner's speed; the 50 ms responsiveness
    // budget is enforced only on a controlled performance host.
    let waiting =
        crate::isolated::scaled_duration(Duration::from_secs(1)).min(Duration::from_secs(4));
    assert!(
        maximum < waiting,
        "guide input waited for the locked writer: {maximum:?}"
    );
    if std::env::var("IPTV_STRICT_GUIDE_LATENCY").as_deref() == Ok("1") {
        assert!(
            maximum < Duration::from_millis(50),
            "guide input budget exceeded: {maximum:?}"
        );
    }
    app.wait_outside(
        "queued favorite saved after unlocking",
        Duration::from_secs(10),
        || {
            lock.query_row("SELECT count(*) FROM favorites", [], |row| {
                row.get::<_, i64>(0)
            })
            .unwrap()
                == 1
        },
    )
    .unwrap();
}

/// A UI read while the app's writer is busy with a long publish (a job
/// that holds it for 6 s) and another connection holds SQLite's write lock
/// with uncommitted deletes: the search screen's program index reads
/// every stored title. On the writer's queue it would wait for the
/// publish; on the reader it reads the last commit at once.
#[test]
#[ignore = "tools/check.sh runs this wall-clock budget separately from other app scenarios"]
fn a_store_read_does_not_wait_for_a_busy_writer() {
    const PUBLISH: Duration = Duration::from_secs(6);
    let Some(home) = isolated!() else { return };
    let mut app = ten_thousand_channels(&home);
    let lock = hold_writer(&home);
    lock.execute_batch("DELETE FROM epg_programs").unwrap();
    iptv_app::occupy_writer(PUBLISH);
    let started = Instant::now();
    app.press_key("/").unwrap();
    app.wait_for("id:search-field").unwrap();
    app.type_text("id:search-field", "Synthetic").unwrap();
    // Fire SearchStore’s debounce before waiting for the database reader.
    app.run_for(Duration::from_millis(200)).unwrap();
    app.wait_for_within("text:Programs · 200+", Duration::from_secs(30))
        .unwrap();
    let elapsed = started.elapsed();
    lock.execute_batch("ROLLBACK").unwrap();
    eprintln!(
        "10k channels / 7 days, writer busy for {PUBLISH:?}: search's program read {elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_secs(3),
        "a read waited for the busy writer: {elapsed:?}"
    );
}

#[test]
fn root_shutdown_drains_a_favorite_write_that_is_waiting_for_sqlite() {
    use crate::personalization::{menu, start};
    let Some(home) = isolated!() else { return };
    let mut fixture = start(home, iptv_settings::Settings::new());
    let lock = rusqlite::Connection::open(&fixture.path).unwrap();
    lock.pragma_update(None, "key", format!("x'{}'", "54".repeat(32)))
        .unwrap();
    lock.execute_batch("BEGIN IMMEDIATE").unwrap();
    menu(&mut fixture.app, "Remove from favorites");
    let source = fixture.source;
    let path = fixture.path.clone();
    let release = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(250));
        lock.execute_batch("ROLLBACK").unwrap();
    });
    drop(fixture.app);
    let store = crate::isolated::open_database(path).unwrap();
    let favorites = store
        .load_channels(
            source,
            &iptv_store_sqlite::ChannelQuery {
                favorites_only: true,
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(
        favorites.len(),
        2,
        "shutdown must drain the accepted edit before returning"
    );
    release.join().unwrap();
}

/// A zap queues the last channel's file write off the UI thread; closing
/// the app right after it still leaves that channel on disk.
#[test]
fn root_shutdown_saves_the_channel_zapped_to_just_before() {
    use crate::personalization::{M3U, start, step};
    let Some(home) = isolated!() else { return };
    let mut fixture = start(home, iptv_settings::Settings::new());
    let app = &mut fixture.app;
    crate::browse_fixture::choose_fullscreen(app);
    step(app.press_key("up"));
    step(app.press_key("up"));
    // The zap opens once the switch delay is over.
    step(app.run_for(Duration::from_millis(600)));
    let file = crate::isolated::data_dir(fixture.home.path())
        .join(format!("last_channel-{}", fixture.source.0));
    drop(fixture.app);
    let expected = iptv_providers::m3u::parse_m3u(M3U).channels.items[2]
        .id
        .as_str()
        .to_owned();
    assert_eq!(std::fs::read_to_string(file).unwrap(), expected);
}
