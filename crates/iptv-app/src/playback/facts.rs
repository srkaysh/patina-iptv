//! Read-only per-window playback facts published for other features.
//!
//! The canonical [`crate::stores::player::PlaybackFacts`] type lives in [`crate::stores::player`].

#[cfg(test)]
mod tests {
    use nsh_core::prelude::*;

    use crate::Playback;
    use std::rc::Rc;

    use crate::stores::player::{PlayerHooks, PlayerStore};

    #[test]
    fn can_cast_live_allows_multiview_detour_and_android_pip_but_blocks_grid_and_desktop_pip() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let (owner, ()) = nsh_core::element::create_root(|| {
            let store = PlayerStore::new(
                0,
                signal(Some(1)),
                signal(Some("ch-1".to_owned())),
                signal(Some("ch-1".to_owned())),
                signal(None),
                signal(None),
                signal(None),
                PlayerHooks {
                    surface_rect: Rc::new(|_| (0.0, 0.0, 0.0, 0.0)),
                    source_prop: Rc::new(|_| None),
                    surface_paused: Rc::new(|_| false),
                    surface_seek: Rc::new(|_| None),
                    picture_size: Rc::new(|_| String::new()),
                    video_track: Rc::new(|_| String::new()),
                    audio_track: Rc::new(|_| String::new()),
                    text_track: Rc::new(|_| String::new()),
                    surface_volume: Rc::new(|_| 100),
                    surface_muted: Rc::new(|_| false),
                    surface_audio_delay: Rc::new(|_| 0),
                    surface_pip: Rc::new(|_| None),
                    on_native_event: Rc::new(|_, _| {}),
                    report_to_tune: Rc::new(|_| {}),
                    main_choice_waiting: Rc::new(|| false),
                },
            );
            let facts = store.facts();
            let pip = crate::root::pip::build_pip_store(Owner::current(), true);
            let can_cast = || facts.can_cast_live(|| false, || pip.in_window());
            assert!(can_cast());

            // PiP in the Android activity keeps casting available.
            assert!(pip.apply_report(true, false, true).is_some());
            assert!(pip.active());
            assert!(can_cast());

            // A separate desktop PiP window blocks casting until it closes.
            pip.configure_desktop();
            assert!(pip.apply_report(true, false, true).is_some());
            assert!(!can_cast());
            assert!(pip.apply_report(true, false, false).is_some());
            assert!(can_cast());

            // Open multiview grid blocks casting, while a full-screen detour tile allows it.
            assert!(!facts.can_cast_live(
                || true,
                || panic!("an open multiview grid suppresses the PiP read"),
            ));
            let mut mv = crate::stores::multiview::State::open(
                1,
                iptv_presentation::multiview::Limits {
                    decoders: 4,
                    connections: None,
                },
            );
            assert!(mv.detour().is_none());
            mv.tap(0, |_| false);
            let full = match mv.dialog() {
                Some(iptv_presentation::multiview::Dialog::Options { items, .. }) => items
                    .iter()
                    .position(|a| *a == iptv_presentation::multiview::TileAction::FullScreen),
                _ => None,
            }
            .expect("FullScreen tile option");
            assert_eq!(
                mv.choose(full),
                iptv_presentation::multiview::Outcome::FullScreen
            );
            assert!(mv.detour().is_some());
            assert!(facts.can_cast_live(|| mv.detour().is_none(), || false));
            assert_eq!(store.playback_untracked(), Playback::Live);
        });
        owner.dispose();
    }
}
