//! What the viewer sees when playback changes between live and catch-up,
//! pinned before the tune and the player are separated (characterization:
//! these hold on the base and must hold after each move). Go Live from a
//! replay: the replay's stream is replaced by the same channel's live one,
//! through exactly one live tune, and the replay's markers go away.
//!
//! Synthetic data only: a playlist picked from a file, channel one with a
//! day of catch-up, its guide a local XMLTV file.

use crate::{AppHeadlessExt, recorded::Recorded};
use nsh_core::MountItem;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::headless::Headless;
use iptv_epg::format_xmltv_time;
use nsh_core::picker::PickedFile;
use nsh_core::platform::Idiom;
use nsh_core::{ImageData, Size, element::Root, prelude::*};
use nsh_engine::EngineConfig;

const IMPORT: Duration = Duration::from_secs(20);
const WAIT: Duration = Duration::from_secs(5);
/// Programs of 45 minutes, "Show <n>" counting from the one on now (0).
const LEN: i64 = 45 * 60;
const LIVE_URL: &str = "http://stream.example.test/one.m3u8";

fn guide(now: i64) -> String {
    let mut xml = String::from(
        "<?xml version=\"1.0\"?><tv><channel id=\"one\"><display-name>One</display-name></channel>",
    );
    let first = now - 86_400 + 20 * 60;
    let live = (now - first) / LEN;
    let mut k = 0;
    while first + k * LEN < now + 6 * 3_600 {
        let (start, stop) = (first + k * LEN, first + (k + 1) * LEN);
        xml.push_str(&format!(
            "<programme channel=\"one\" start=\"{}\" stop=\"{}\"><title>Show {}</title></programme>",
            format_xmltv_time(start),
            format_xmltv_time(stop),
            k - live
        ));
        k += 1;
    }
    xml + "</tv>"
}

/// Every stream the player is given, in order: its URL and whether it is
/// live (a replay's source says `live: false`).
type Opened = Recorded<Vec<(String, bool)>>;

fn watch_streams(app: &mut Headless) -> Opened {
    let opened = Opened::default();
    let seen = opened.clone();
    app.observe(move |_, batch| {
        for item in &batch.items {
            if let MountItem::ComponentProps { props, .. } = item {
                for (name, value) in props {
                    if name.as_ref() == "source"
                        && let Some(value) = value
                    {
                        let source = crate::support::upstream_source(value);
                        if let Some(url) = source["url"].as_str() {
                            let live = source["live"] != false;
                            seen.record(|all| all.push((url.to_owned(), live)));
                        }
                    }
                }
            }
        }
    });
    opened
}

/// Go Live from a replay of the program on now: one new live tune, the
/// channel's live stream replaces the archive, and the replay marker goes.
#[test]
fn go_live_from_a_replay_replaces_the_archive_with_one_live_tune() {
    let Some(home) = isolated!() else { return };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let now = now.div_euclid(60) * 60 + 45;
    let guide_path = home.path().join("guide.xml");
    std::fs::write(&guide_path, guide(now)).unwrap();
    let playlist = format!(
        "#EXTM3U url-tvg=\"{}\"\n\
         #EXTINF:-1 tvg-id=\"one\" group-title=\"News\" catchup=\"shift\" catchup-days=\"1\",Test Channel One\n{LIVE_URL}\n",
        guide_path.display()
    );
    let config = EngineConfig {
        viewport: Size::new(px(960.0), px(540.0)),
        ..EngineConfig::new(Root::of::<iptv_app::App>())
    };
    let mut app = Headless::start_controlled(config).unwrap();
    let opened = watch_streams(&mut app);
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
    step(app.wait_for_within("text:Show 0", IMPORT));
    step(app.set_environment("a TV", |e| e.idiom = Idiom::Tv));

    // Play the program on now from its beginning: an archive stream.
    let pick_menu = |app: &mut Headless, label: &str| {
        let selector = format!("id:menu-panel >> role:menuitem[{label}]");
        for _ in 0..40 {
            if app
                .screen()
                .accessibility_state(&selector)
                .is_ok_and(|state| state.selected)
            {
                step(app.press_key("enter"));
                return;
            }
            step(app.press_key("down"));
        }
        panic!("the D-pad did not reach {label}");
    };
    step(app.press_key("m"));
    pick_menu(&mut app, "More options");
    pick_menu(&mut app, "Play from the beginning");
    step(app.wait_for("text:CATCH-UP"));
    let archive = opened.wait(&mut app, "the archive opens", WAIT, |all| {
        all.last().is_some_and(|(_, live)| !live)
    });
    let opens = iptv_app::player_opens(0);
    let requests = iptv_app::main_tune_requests();
    let before = archive.len();

    // Go Live (Next, Short, in every player context).
    step(app.raw_key_tap("MediaTrackNext"));
    step(app.wait_for_gone("text:CATCH-UP", WAIT));
    let live = opened.wait(&mut app, "the live stream opens", WAIT, |all| {
        all.last().is_some_and(|(_, live)| *live)
    });
    assert_eq!(
        live[before..]
            .iter()
            .map(|(url, live)| (url.as_str(), *live))
            .collect::<Vec<_>>(),
        [(LIVE_URL, true)],
        "the live stream replaces the archive, once"
    );
    assert_eq!(
        iptv_app::main_tune_requests(),
        requests + 1,
        "Go Live is one live tune"
    );
    assert_eq!(iptv_app::player_opens(0), opens + 1, "and one open");

    // A second Go Live over live video changes nothing.
    step(app.raw_key_tap("MediaTrackNext"));
    app.assert_quiet(Duration::from_millis(300));
    assert_eq!(iptv_app::main_tune_requests(), requests + 1);
    opened.never("a second Go Live opens nothing", |all| {
        all.len() != before + 1
    });
}
