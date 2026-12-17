//! End-to-end verification of the boundary delay switch across `isolated!`
//! child processes, covering hit logging on passing runs, operation+phase
//! selection before occurrence counting, and separate source-preparation hits
//! for local return after casting, second-tile opening, and iPad reauthorization.

use std::path::Path;
use std::process::Command;

fn run_child_scenario(
    scenario: &str,
    log_path: &Path,
    extra_env: &[(&str, &str)],
) -> Vec<serde_json::Value> {
    let exe = std::env::current_exe().expect("current test executable");
    let mut cmd = Command::new(exe);
    cmd.args([scenario, "--exact", "--nocapture", "--test-threads=1"])
        .env_remove("IPTV_TEST_BOUNDARY_DELAY_SEED")
        .env_remove(crate::isolated::CHILD)
        .env_remove("NEXTEST")
        .env_remove("NEXTEST_EXECUTION_MODE")
        .env_remove("NEXTEST_TEST_NAME")
        .env_remove(iptv_runtime::boundary_delay::SCENARIO_ENV)
        .env_remove(iptv_runtime::boundary_delay::DELAY_MS_ENV)
        .env_remove(iptv_runtime::boundary_delay::SPEC_ENV)
        .env_remove(iptv_runtime::boundary_delay::SCENARIO_SELECTOR_ENV)
        .env_remove(iptv_runtime::boundary_delay::OPERATION_SELECTOR_ENV)
        .env_remove(iptv_runtime::boundary_delay::PHASE_SELECTOR_ENV)
        .env_remove(iptv_runtime::boundary_delay::SURFACE_SELECTOR_ENV)
        .env_remove(iptv_runtime::boundary_delay::OCCURRENCE_SELECTOR_ENV)
        .env(iptv_runtime::boundary_delay::LOG_ENV, log_path);
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    let output = cmd.output().expect("spawn child scenario");
    assert!(
        output.status.success(),
        "child scenario {scenario} failed ({}):\nstdout:\n{}\nstderr:\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    let raw = std::fs::read_to_string(log_path).unwrap_or_else(|e| {
        panic!(
            "expected boundary delay log at {} for {scenario}: {e}",
            log_path.display()
        )
    });
    raw.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("valid JSONL hit record"))
        .collect()
}

#[test]
fn records_separate_source_preparation_hit_for_cast_return() {
    let dir = tempfile::tempdir().unwrap();
    let log_file = dir.path().join("cast_return.jsonl");
    let scenario = "casting::this_mac_after_a_chromecast_restores_the_play_bar";
    let records = run_child_scenario(
        scenario,
        &log_file,
        &[
            (iptv_runtime::boundary_delay::DELAY_MS_ENV, "25"),
            (
                iptv_runtime::boundary_delay::OPERATION_SELECTOR_ENV,
                "source_preparation",
            ),
            (
                iptv_runtime::boundary_delay::PHASE_SELECTOR_ENV,
                "cast_return",
            ),
            (iptv_runtime::boundary_delay::SURFACE_SELECTOR_ENV, "0"),
            (iptv_runtime::boundary_delay::OCCURRENCE_SELECTOR_ENV, "1"),
        ],
    );
    assert_eq!(records.len(), 1, "expected exactly 1 hit: {records:?}");
    assert_eq!(records[0]["scenario"], scenario);
    assert_eq!(records[0]["operation"], "source_preparation");
    assert_eq!(records[0]["phase"], "cast_return");
    assert_eq!(records[0]["surface"], 0);
    assert_eq!(records[0]["occurrence"], 1);
    assert_eq!(records[0]["delay_ms"], 25);
    assert_eq!(records[0]["outcome"], "completed");
}

#[test]
fn records_separate_source_preparation_hit_for_second_tile_opening() {
    let dir = tempfile::tempdir().unwrap();
    let log_file = dir.path().join("second_tile.jsonl");
    let scenario = "casting::multiview_adds_a_second_tile_at_the_default_streams_at_once";
    let records = run_child_scenario(
        scenario,
        &log_file,
        &[
            (iptv_runtime::boundary_delay::DELAY_MS_ENV, "25"),
            (
                iptv_runtime::boundary_delay::OPERATION_SELECTOR_ENV,
                "source_preparation",
            ),
            (
                iptv_runtime::boundary_delay::PHASE_SELECTOR_ENV,
                "multiview_tile",
            ),
            (iptv_runtime::boundary_delay::SURFACE_SELECTOR_ENV, "1"),
            (iptv_runtime::boundary_delay::OCCURRENCE_SELECTOR_ENV, "1"),
        ],
    );
    assert_eq!(records.len(), 1, "expected exactly 1 hit: {records:?}");
    assert_eq!(records[0]["scenario"], scenario);
    assert_eq!(records[0]["operation"], "source_preparation");
    assert_eq!(records[0]["phase"], "multiview_tile");
    assert_eq!(records[0]["surface"], 1);
    assert_eq!(records[0]["occurrence"], 1);
    assert_eq!(records[0]["delay_ms"], 25);
    assert_eq!(records[0]["outcome"], "completed");
}

#[test]
fn records_separate_source_preparation_hit_for_ipad_reauthorization() {
    let dir = tempfile::tempdir().unwrap();
    let log_file = dir.path().join("ipad_reauth.jsonl");
    let scenario = "ipad_windows::ipad_another_app_beside_changes_nothing_and_a_reauthorized_return_reopens_once";
    let records = run_child_scenario(
        scenario,
        &log_file,
        &[
            (iptv_runtime::boundary_delay::DELAY_MS_ENV, "25"),
            (
                iptv_runtime::boundary_delay::OPERATION_SELECTOR_ENV,
                "source_preparation",
            ),
            (
                iptv_runtime::boundary_delay::PHASE_SELECTOR_ENV,
                "reauthorize",
            ),
            (iptv_runtime::boundary_delay::SURFACE_SELECTOR_ENV, "0"),
            (iptv_runtime::boundary_delay::OCCURRENCE_SELECTOR_ENV, "1"),
        ],
    );
    assert_eq!(records.len(), 1, "expected exactly 1 hit: {records:?}");
    assert_eq!(records[0]["scenario"], scenario);
    assert_eq!(records[0]["operation"], "source_preparation");
    assert_eq!(records[0]["phase"], "reauthorize");
    assert_eq!(records[0]["surface"], 0);
    assert_eq!(records[0]["occurrence"], 1);
    assert_eq!(records[0]["delay_ms"], 25);
    assert_eq!(records[0]["outcome"], "completed");
}

#[test]
fn targets_native_cast_load_without_counting_earlier_phases() {
    let dir = tempfile::tempdir().unwrap();
    let log_file = dir.path().join("native_load.jsonl");
    let scenario =
        "casting::native_airplay_remote_controls_and_play_here_share_the_one_stream_handoff";
    let records = run_child_scenario(
        scenario,
        &log_file,
        &[
            (iptv_runtime::boundary_delay::DELAY_MS_ENV, "25"),
            (iptv_runtime::boundary_delay::OPERATION_SELECTOR_ENV, "cast"),
            (
                iptv_runtime::boundary_delay::PHASE_SELECTOR_ENV,
                "native.load",
            ),
            (iptv_runtime::boundary_delay::OCCURRENCE_SELECTOR_ENV, "1"),
        ],
    );
    assert_eq!(records.len(), 1, "expected exactly 1 hit: {records:?}");
    assert_eq!(records[0]["scenario"], scenario);
    assert_eq!(records[0]["operation"], "cast");
    assert_eq!(records[0]["phase"], "native.load");
    assert_eq!(records[0]["occurrence"], 1);
    assert_eq!(records[0]["delay_ms"], 25);
    assert_eq!(records[0]["outcome"], "completed");
}

#[test]
fn guide_outcome_survives_seeded_worker_delays() {
    let dir = tempfile::tempdir().unwrap();
    let scenario = "guide_pages::older_days_are_read_in_when_browsing_back";
    let run = |maximum: &str, seed: Option<&str>| {
        let outcome = dir.path().join(format!("{maximum}.json"));
        let mut env = vec![
            (iptv_runtime::boundary_delay::DELAY_MS_ENV, maximum),
            ("IPTV_TEST_GUIDE_OUTCOME", outcome.to_str().unwrap()),
        ];
        if let Some(seed) = seed {
            env.push(("IPTV_TEST_BOUNDARY_DELAY_SEED", seed));
        }
        let records =
            run_child_scenario(scenario, &dir.path().join(format!("{maximum}.jsonl")), &env);
        assert!(
            records
                .iter()
                .any(|r| r["operation"] == "store_results" && r["outcome"] == "completed"),
            "{records:?}"
        );
        if let Some(seed) = seed {
            let seed = seed.parse::<u64>().unwrap();
            assert!(
                records
                    .iter()
                    .all(|r| r["seed"] == seed && r["delay_ms"].as_u64().unwrap() <= 60),
                "{records:?}"
            );
            assert!(
                records.iter().any(|r| r["delay_ms"].as_u64().unwrap() > 0),
                "{records:?}"
            );
        }
        serde_json::from_slice::<[bool; 3]>(&std::fs::read(outcome).unwrap()).unwrap()
    };
    let baseline = run("0", None);
    let jittered = run("60", Some("48291"));
    assert_eq!(
        baseline, jittered,
        "guide membership changed under seed 48291"
    );
}

#[test]
fn records_store_results_read_and_write_hits() {
    let dir = tempfile::tempdir().unwrap();
    let log_file = dir.path().join("store_results.jsonl");
    let scenario = "guide_pages::older_days_are_read_in_when_browsing_back";
    let records = run_child_scenario(
        scenario,
        &log_file,
        &[
            (iptv_runtime::boundary_delay::DELAY_MS_ENV, "10"),
            (
                iptv_runtime::boundary_delay::OPERATION_SELECTOR_ENV,
                "store_results",
            ),
        ],
    );
    assert!(
        records.iter().any(|r| r["scenario"] == scenario
            && r["operation"] == "store_results"
            && r["phase"] == "read"
            && r["outcome"] == "completed"),
        "expected at least one completed store_results read hit: {records:?}"
    );
    assert!(
        records.iter().any(|r| r["scenario"] == scenario
            && r["operation"] == "store_results"
            && r["phase"] == "write"
            && r["outcome"] == "completed"),
        "expected at least one completed store_results write hit: {records:?}"
    );
}

#[test]
fn records_import_publication_hit_for_fresh_playlist() {
    let dir = tempfile::tempdir().unwrap();
    let log_file = dir.path().join("import_publication.jsonl");
    let scenario = "guide_pages::older_days_are_read_in_when_browsing_back";
    let records = run_child_scenario(
        scenario,
        &log_file,
        &[
            (iptv_runtime::boundary_delay::DELAY_MS_ENV, "25"),
            (
                iptv_runtime::boundary_delay::OPERATION_SELECTOR_ENV,
                "import_publication",
            ),
            (iptv_runtime::boundary_delay::PHASE_SELECTOR_ENV, "add"),
            (iptv_runtime::boundary_delay::OCCURRENCE_SELECTOR_ENV, "1"),
        ],
    );
    assert_eq!(records.len(), 1, "expected exactly 1 hit: {records:?}");
    assert_eq!(records[0]["scenario"], scenario);
    assert_eq!(records[0]["operation"], "import_publication");
    assert_eq!(records[0]["phase"], "add");
    assert_eq!(records[0]["occurrence"], 1);
    assert_eq!(records[0]["delay_ms"], 25);
    assert_eq!(records[0]["outcome"], "completed");
}

#[test]
fn file_pick_arrives_after_input_step_settles() {
    use crate::headless::Headless;
    use nsh_core::picker::PickedFile;
    use nsh_core::{ImageData, Size, element::Root, prelude::*};
    use nsh_engine::EngineConfig;

    let Some(_home) = isolated!() else { return };
    let playlist = "#EXTM3U\n#EXTINF:-1 group-title=\"News\",Late Pick Channel\nhttp://stream.example.test/one.m3u8\n";
    let config = EngineConfig {
        viewport: Size::new(px(1280.0), px(720.0)),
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

    // Hold the file_picks boundary hook deterministically so we never race a
    // wall-clock timer against `app.press`'s settle window.
    let hold = iptv_runtime::boundary_delay::hold_next("file_picks", "pick_files");

    // Press the picker button and let the input step settle while held.
    step(app.press("text:Choose a file…"));
    step(app.wait_outside(
        "file_picks hook entered",
        std::time::Duration::from_secs(5),
        || hold.is_entered(),
    ));
    assert!(
        app.picks().is_empty(),
        "Picker.pickFiles must arrive after the input step settles when file_picks is held"
    );
    assert!(
        app.pending_pick().is_none(),
        "no pending pick should be visible immediately after settle"
    );
    hold.release();

    // The screen wait must answer the late request through on_pick. The
    // filename appears only after the app also saves its private copy.
    step(
        app.wait_until("late playlist file request", nsh_testing::WAIT, |screen| {
            !screen.picks().is_empty()
        }),
    );
    assert!(
        app.pending_pick().is_none(),
        "late pick was left unanswered"
    );
    step(app.wait_for("text:synthetic.m3u"));
    assert_eq!(
        app.picks().len(),
        1,
        "late pick must have arrived and been answered"
    );
}

/// A first-run wizard on the file form with one synthetic playlist to pick,
/// at the "Choose a file…" control.
fn wizard_at_the_file_picker() -> crate::headless::Headless {
    use crate::headless::Headless;
    use nsh_core::picker::PickedFile;
    use nsh_core::{ImageData, Size, element::Root, prelude::*};
    use nsh_engine::EngineConfig;

    let playlist = "#EXTM3U\n#EXTINF:-1 group-title=\"News\",Held Copy Channel\nhttp://stream.example.test/one.m3u8\n";
    let config = EngineConfig {
        viewport: Size::new(px(1280.0), px(720.0)),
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
    app
}

/// The copy of a chosen file is held open at its `keep_file` boundary: the
/// wizard shows the name at once, and the hold's release is the completion
/// signal the test waits for (docs/test-stability.md category 3).
#[test]
fn a_chosen_file_shows_its_name_at_once_while_its_copy_is_held() {
    let Some(_home) = isolated!() else { return };
    let mut app = wizard_at_the_file_picker();
    let step = |r: Result<(), String>| r.unwrap_or_else(|e| panic!("{e}"));
    let hold = iptv_runtime::boundary_delay::hold_next("file_picks", "keep_file");
    step(app.press("text:Choose a file…"));
    step(app.wait_outside(
        "the copy of the chosen file held at keep_file",
        std::time::Duration::from_secs(10),
        || hold.is_entered(),
    ));
    step(app.wait_for("text:synthetic.m3u, saving…"));
    hold.release();
    // `text:` matches the whole text, so the bare name appears only once the
    // copy is kept: a positive signal that cannot pass before the label ever
    // showed "saving…".
    step(app.wait_for("text:synthetic.m3u"));
}

#[test]
fn add_pressed_while_the_copy_is_held_starts_when_the_copy_is_kept() {
    let Some(_home) = isolated!() else { return };
    let mut app = wizard_at_the_file_picker();
    let step = |r: Result<(), String>| r.unwrap_or_else(|e| panic!("{e}"));
    let hold = iptv_runtime::boundary_delay::hold_next("file_picks", "keep_file");
    step(app.press("text:Choose a file…"));
    step(app.wait_outside(
        "the copy of the chosen file held at keep_file",
        std::time::Duration::from_secs(10),
        || hold.is_entered(),
    ));
    step(app.wait_for("text:synthetic.m3u, saving…"));
    step(app.press("text:Add playlist"));
    // Nothing on screen proves a press was waited on rather than ignored, and
    // a negative check right after the press could pass before the press is
    // handled. The import that starts only after the release is the signal;
    // that Add waits in the wizard's state is proved by the presentation and
    // store tests (`add_pressed_while_the_copy_is_written_starts_when_it_arrives`).
    hold.release();
    step(app.wait_for_import("text:Playlist added"));
}

/// A copy that cannot be written says so and leaves the file field empty.
/// The private directory's `playlists` entry is a plain file, so the copy
/// fails for a real reason in the real host; the message is the completion
/// signal (docs/test-stability.md category 3).
#[test]
fn a_chosen_file_that_cannot_be_kept_says_so() {
    let Some(home) = isolated!() else { return };
    let mut app = wizard_at_the_file_picker();
    let step = |r: Result<(), String>| r.unwrap_or_else(|e| panic!("{e}"));
    std::fs::write(home.data_dir().join("playlists"), b"not a directory")
        .expect("block the private playlists directory");
    step(app.press("text:Choose a file…"));
    step(app.wait_for("text:That file could not be saved. Choose it again."));
    // The same update that shows the message clears the saving label.
    assert!(!app.shows("synthetic.m3u, saving…"));
}

#[test]
fn records_file_picks_hit_and_verifies_request_arrives_after_settle() {
    let dir = tempfile::tempdir().unwrap();
    let log_file = dir.path().join("file_picks.jsonl");
    let scenario = "boundary_delay::file_pick_arrives_after_input_step_settles";
    let records = run_child_scenario(
        scenario,
        &log_file,
        &[
            (iptv_runtime::boundary_delay::DELAY_MS_ENV, "1"),
            (
                iptv_runtime::boundary_delay::OPERATION_SELECTOR_ENV,
                "file_picks",
            ),
            (
                iptv_runtime::boundary_delay::PHASE_SELECTOR_ENV,
                "pick_files",
            ),
            (iptv_runtime::boundary_delay::OCCURRENCE_SELECTOR_ENV, "1"),
        ],
    );
    assert_eq!(records.len(), 1, "expected exactly 1 hit: {records:?}");
    assert_eq!(records[0]["scenario"], scenario);
    assert_eq!(records[0]["operation"], "file_picks");
    assert_eq!(records[0]["phase"], "pick_files");
    assert_eq!(records[0]["occurrence"], 1);
    assert_eq!(records[0]["delay_ms"], 1);
    assert_eq!(records[0]["outcome"], "completed");
}

#[test]
fn dns_delay_hits_reserved_test_host() {
    use crate::headless::Headless;
    use nsh_core::{Size, element::Root, prelude::*};
    use nsh_engine::EngineConfig;

    let Some(_home) = isolated!() else { return };
    let config = EngineConfig {
        viewport: Size::new(px(1280.0), px(720.0)),
        ..EngineConfig::new(Root::of::<iptv_app::App>())
    };
    let mut app = Headless::start_controlled(config).unwrap();
    let step = |r: Result<(), String>| r.unwrap_or_else(|e| panic!("{e}"));
    step(app.wait_for("id:wizard-welcome"));
    step(app.press("id:wizard-welcome-add"));
    step(app.wait_for("id:wizard-form"));
    app.set_clipboard(Some(
        "http://unreachable.example.test/playlist.m3u".to_owned(),
    ));
    step(app.press("id:wizard-paste"));
    step(app.wait_for("text:http://unreachable.example.test/playlist.m3u"));
    step(app.press("id:wizard-submit"));
    step(app.wait_for_import(
        "text:No answer from the server. Check the address and the connection, then try again.",
    ));
}

#[test]
fn records_dns_hit_for_reserved_test_host() {
    let dir = tempfile::tempdir().unwrap();
    let log_file = dir.path().join("dns.jsonl");
    let scenario = "boundary_delay::dns_delay_hits_reserved_test_host";
    let records = run_child_scenario(
        scenario,
        &log_file,
        &[
            (iptv_runtime::boundary_delay::DELAY_MS_ENV, "25"),
            (iptv_runtime::boundary_delay::OPERATION_SELECTOR_ENV, "dns"),
            (iptv_runtime::boundary_delay::OCCURRENCE_SELECTOR_ENV, "1"),
        ],
    );
    assert_eq!(records.len(), 1, "expected exactly 1 hit: {records:?}");
    assert_eq!(records[0]["scenario"], scenario);
    assert_eq!(records[0]["operation"], "dns");
    assert_eq!(records[0]["phase"], "system");
    assert_eq!(records[0]["occurrence"], 1);
    assert_eq!(records[0]["delay_ms"], 25);
    assert_eq!(records[0]["outcome"], "completed");
}
