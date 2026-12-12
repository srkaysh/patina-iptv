//! Baseline pins for `playback/media.rs`.

use iptv_core::tracks::{Kind, Tracks, VideoTrack};
use iptv_presentation::player_info::StreamFormat;
use iptv_presentation::tracks::Choice;

use super::{record_effect, with_fixture};
use crate::playback::media;

fn sample_tracks() -> Tracks {
    Tracks {
        video: vec![VideoTrack {
            id: "v1".to_owned(),
            label: "1080p".to_owned(),
            width: 1920,
            height: 1080,
            fps: 59.94,
            bitrate: 5_000_000,
        }],
        audio: vec![],
        text: vec![],
        selected_video: Some("v1".to_owned()),
        selected_audio: None,
        selected_text: None,
    }
}

#[test]
fn media_reset_writes_tracks_choice_and_format_in_separate_ordered_updates() {
    with_fixture(|fx| {
        let ui = fx.owner;
        let main = fx.player.main();

        media::on_tracks(main, 0, sample_tracks());
        media::choose(main, Kind::Audio, "a1".to_owned());
        media::on_format(main, Some(59.94), Some(6));
        main.size.set(Some((3840, 2160)));

        let trace = record_effect(ui, move || {
            (
                main.tracks.get() != Tracks::default(),
                main.choice.get() != Choice::default(),
                main.format.get() != StreamFormat::default(),
            )
        });
        trace.borrow_mut().clear();

        // Expected separate updates in media::reset(ui, 0):
        // 1. tracks -> default
        // 2. choice -> default
        // 3. format -> default
        media::reset(main, 0);
        assert_eq!(main.size.get(), None);

        assert_eq!(
            *trace.borrow(),
            vec![
                (false, true, true),
                (false, false, true),
                (false, false, false),
            ]
        );

        // Second reset when already default emits zero updates.
        trace.borrow_mut().clear();
        media::reset(main, 0);
        assert!(trace.borrow().is_empty());

        fx.dispose();
    });
}

#[test]
fn media_choose_on_tracks_and_on_format_deduplicate_unchanged_writes() {
    with_fixture(|fx| {
        let ui = fx.owner;
        let main = fx.player.main();

        // choose() updates Video, Audio, and Text independently.
        media::choose(main, Kind::Video, "v1".to_owned());
        media::choose(main, Kind::Audio, "a1".to_owned());
        media::choose(main, Kind::Text, "off".to_owned());
        let choice = main.choice.get_untracked();
        assert_eq!(choice.video, "v1");
        assert_eq!(choice.audio, "a1");
        assert_eq!(choice.text, "off");

        // on_tracks() skips redundant set when equal.
        let tracks = sample_tracks();
        let tracks_trace = record_effect(ui, move || main.tracks.get().video.len());
        tracks_trace.borrow_mut().clear();
        media::on_tracks(main, 0, tracks.clone());
        media::on_tracks(main, 0, tracks);
        assert_eq!(*tracks_trace.borrow(), vec![1]);

        // on_format() updates fps and channels, skipping redundant set when equal.
        let fmt_trace = record_effect(ui, move || {
            let f = main.format.get();
            (f.fps.round() as u32, f.channels)
        });
        fmt_trace.borrow_mut().clear();
        media::on_format(main, Some(50.0), Some(2));
        media::on_format(main, Some(50.0), Some(2));
        media::on_format(main, None, Some(6));
        assert_eq!(*fmt_trace.borrow(), vec![(50, 2), (50, 6)]);

        fx.dispose();
    });
}
