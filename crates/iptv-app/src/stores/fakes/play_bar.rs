//! Fake `PlayBarPort` and store tests for
//! [`PlayBarStore`](crate::stores::play_bar::PlayBarStore).

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use iptv_core::guide::SyntheticSchedule;
use iptv_presentation::play_bar::layout::Arrangement as Layout;
use nsh_core::prelude::view;

use crate::Playback;
use crate::stores::play_bar::{BackDestination, PlayBarHooks, PlayBarPort};

type PendingTimeout = (Duration, Box<dyn FnOnce()>);

#[derive(Default)]
pub(crate) struct FakePlayBarState {
    pub(crate) now_ms: Cell<u64>,
    pub(crate) drop_timeouts: Cell<bool>,
    pub(crate) calls: RefCell<Vec<String>>,
    pub(crate) timeouts: RefCell<Vec<PendingTimeout>>,
}

pub(crate) struct FakePlayBarPort {
    pub(crate) state: Rc<FakePlayBarState>,
}

impl PlayBarPort for FakePlayBarPort {
    fn now_ms(&self) -> u64 {
        self.state.now_ms.get()
    }

    fn schedule_timeout(&self, duration: Duration, on_fire: Box<dyn FnOnce()>) {
        self.state
            .calls
            .borrow_mut()
            .push(format!("schedule_timeout({}ms)", duration.as_millis()));
        if !self.state.drop_timeouts.get() {
            self.state.timeouts.borrow_mut().push((duration, on_fire));
        }
    }
}

/// The classification of a window playing `channel` live, for fakes that set a
/// playing channel: derive `playing_kind` from it so the two cannot disagree.
pub(crate) fn live_kind(channel: Option<usize>) -> crate::PlayingKind {
    crate::PlayingKind::classify(channel, Playback::Live, false, false)
}

pub(crate) fn hooks() -> PlayBarHooks {
    PlayBarHooks {
        shows: Rc::new(|| true),
        back_controls: Rc::new(|| false),
        keys_shown: Rc::new(|| false),
        layer_accessibility_hidden: Rc::new(|| false),
        back_destination: Rc::new(|| BackDestination::Guide),
        hide_panels: Rc::new(|| {}),
        layout: Rc::new(Layout::default),
        show_timeline: Rc::new(|| false),
        control_shown: Rc::new(|_| true),
        control_enabled: Rc::new(|_| true),
        control_label: Rc::new(|_| "Control"),
        activate: Rc::new(|_, _| {}),
        touch_zap_touched: Rc::new(|| {}),
        apple_airplay_picker: Rc::new(|| false),
        airplay_overlay: Rc::new(|_| view()),
        cast_is_busy: Rc::new(|| false),
        cast_paused_intent: Rc::new(|| false),
        cast_paused: Rc::new(|| false),
        cast_picker_open: Rc::new(|| false),
        cast_airplay_beside_cast: Rc::new(|| false),
        cast_airplay_in_use: Rc::new(|| false),
        cast_is_remote: Rc::new(|| false),
        chooser_is_more: Rc::new(|| false),
        chooser_is_cast: Rc::new(|| false),
        recording_active: Rc::new(|| false),
        multiview_disabled_reason: Rc::new(|| None),
        is_muted: Rc::new(|| false),
        volume_level: Rc::new(|| 100),
        audible_volume: Rc::new(|| 100),
        set_volume: Rc::new(|_| {}),
        is_favorite: Rc::new(|| false),
        play_again: Rc::new(|| false),
        playing_kind: Rc::new(|| live_kind(Some(0))),
        replay_controls: Rc::new(|| false),
        on_demand_seekable: Rc::new(|| false),
        on_demand_title: Rc::new(|| None),
        playing_channel: Rc::new(|| Some(0)),
        pending_channel: Rc::new(|| None),
        playback_kind: Rc::new(|| Playback::Live),
        is_paused: Rc::new(|| false),
        video_size: Rc::new(|| None),
        stream_fps: Rc::new(|| 0.0),
        seek_elapsed: Rc::new(|| None),
        seek_span: Rc::new(|| None),
        seek_to: Rc::new(|_, _| {}),
        seek_timeline: Rc::new(|_| {}),
        guide_data: Rc::new(|| 0),
        focus_now: Rc::new(|| 0),
        catalog: Rc::new(|| Rc::new(SyntheticSchedule)),
        channel_number: Rc::new(|i| Some((i + 1) as u32)),
        tile_number: Rc::new(|i| (i + 1) as u32),
        channel_name: Rc::new(|i| format!("Channel {i}")),
        score_privacy: Rc::new(crate::kit::listing_labels::ScorePrivacy::default),
        recent_channels: Rc::new(Vec::new),
        live_games: Rc::new(|| None),
        game: Rc::new(|| None),
        replay_labels: Rc::new(|| None),
        strip_picked: Rc::new(|_| {}),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stores::play_bar::{PlayBarCommand, PlayBarStore, StripPick};
    use iptv_presentation::play_bar::Control;
    use iptv_presentation::play_bar::strip::Item;
    use nsh_core::element::batch;
    use nsh_core::element::{Runtime, create_root};
    use nsh_core::prelude::signal;

    #[test]
    fn play_bar_pointer_moved_focus_and_idle_timeout_hide() {
        let rt = Runtime::default();
        let _entered = rt.enter();
        let state = Rc::new(FakePlayBarState::default());
        let (owner, store) = create_root(|| {
            PlayBarStore::new(
                FakePlayBarPort {
                    state: Rc::clone(&state),
                },
                hooks(),
            )
        });

        assert!(!store.shown());
        store.command(PlayBarCommand::SetIdleMs(3_000));
        store.command(PlayBarCommand::PointerMoved);
        assert!(store.shown());

        store.command(PlayBarCommand::FocusControl(Control::PlayPause));
        assert_eq!(store.focus(), Some(Control::PlayPause));
        store.command(PlayBarCommand::MoveFocus {
            delta: 1,
            enabled: vec![Control::PlayPause, Control::Volume],
        });
        assert_eq!(store.focus(), Some(Control::Volume));

        // Fire scheduled auto-hide timeout past idle deadline.
        assert!(!state.timeouts.borrow().is_empty());
        let pending: Vec<_> = state.timeouts.borrow_mut().drain(..).collect();
        for (dur, cb) in pending {
            state
                .now_ms
                .set(state.now_ms.get().saturating_add(dur.as_millis() as u64));
            cb();
        }
        assert!(!store.shown());

        owner.dispose();
    }

    #[test]
    fn play_bar_dropped_timeout_and_hold_keep_bar_visible() {
        let rt = Runtime::default();
        let _entered = rt.enter();
        let state = Rc::new(FakePlayBarState::default());
        state.drop_timeouts.set(true);
        let (owner, store) = create_root(|| {
            PlayBarStore::new(
                FakePlayBarPort {
                    state: Rc::clone(&state),
                },
                hooks(),
            )
        });

        // 1. With drop_timeouts=true, auto-hide cannot fire and bar remains shown.
        store.command(PlayBarCommand::SetIdleMs(2_000));
        store.command(PlayBarCommand::PointerMoved);
        assert!(store.shown());
        assert!(state.timeouts.borrow().is_empty());

        // 2. KeepUntil holds the bar open even when timeouts are enabled and fired.
        state.drop_timeouts.set(false);
        store.command(PlayBarCommand::KeepUntil(20_000));
        assert!(store.holding_untracked());
        state.now_ms.set(10_000);
        let pending: Vec<_> = state.timeouts.borrow_mut().drain(..).collect();
        for (_, cb) in pending {
            cb();
        }
        assert!(store.shown());

        owner.dispose();
    }

    /// The recently watched strip opens on the channel watched before,
    /// moves along TV Guide, the channels and Clear by item, acts only on
    /// the item it highlights, and goes with the bar (#770).
    #[test]
    fn the_strip_keeps_its_focus_by_item_and_goes_with_the_bar() {
        use std::cell::RefCell;
        let rt = Runtime::default();
        let _entered = rt.enter();
        let state = Rc::new(FakePlayBarState::default());
        let picked = Rc::new(RefCell::new(Vec::new()));
        let picks = Rc::clone(&picked);
        let (owner, (store, row, playing, pending)) = create_root(|| {
            // The runtime's list, newest first; channel 0 plays.
            let row = signal(vec![0_usize, 5, 9, 2]);
            let playing = signal(0_usize);
            let pending = signal(None::<usize>);
            let store = PlayBarStore::new(
                FakePlayBarPort {
                    state: Rc::clone(&state),
                },
                PlayBarHooks {
                    recent_channels: Rc::new(move || row.get()),
                    playing_channel: Rc::new(move || Some(playing.get())),
                    playing_kind: Rc::new(move || live_kind(Some(playing.get()))),
                    pending_channel: Rc::new(move || pending.get()),
                    strip_picked: Rc::new(move |pick| picks.borrow_mut().push(pick)),
                    ..hooks()
                },
            );
            store.bind_strip();
            (store, row, playing, pending)
        });
        let at = move || store.strip_index(&store.strip_row());
        owner.run(|| {
            assert_eq!(at(), None, "closed");
            store.command(PlayBarCommand::OpenStrip);
            assert!(store.shown() && store.strip_open());
            assert_eq!(at(), Some(1), "on 5, the channel watched before");
            store.command(PlayBarCommand::MoveStrip(1));
            assert_eq!(at(), Some(2));
        });
        // A zap waiting to tune to 9 changes nothing in the strip: the key
        // that cancels it must find 9 where the focus shows it. Effects run
        // once the change is done, outside the owner's run.
        pending.set(Some(9));
        owner.run(|| assert_eq!(at(), Some(2)));
        pending.set(None);
        // 9 started playing (another window played 7 meanwhile): it left
        // the strip, and focus takes its first channel, where it shows.
        batch(|| {
            playing.set(9);
            row.set(vec![9, 7, 0, 5, 2]);
        });
        owner.run(|| {
            assert_eq!(at(), Some(1));
            store.command(PlayBarCommand::PickStrip(None));
            assert_eq!(*picked.borrow(), [StripPick::Channel(7)]);
            assert!(!store.shown() && !store.strip_open(), "a channel closes it");
            // TV Guide first; the ends hold.
            store.command(PlayBarCommand::OpenStrip);
            store.command(PlayBarCommand::MoveStrip(-1));
            store.command(PlayBarCommand::MoveStrip(-1));
            assert_eq!(at(), Some(0));
            store.command(PlayBarCommand::PickStrip(None));
            assert_eq!(picked.borrow().last(), Some(&StripPick::Guide));
            assert!(!store.shown(), "the guide closes it");
            // Clear last; the strip stays.
            store.command(PlayBarCommand::OpenStrip);
            store.command(PlayBarCommand::MoveStrip(10));
            assert_eq!(at(), Some(5), "TV Guide, four channels, Clear");
            store.command(PlayBarCommand::PickStrip(None));
            assert_eq!(picked.borrow().last(), Some(&StripPick::Clear));
            assert!(store.strip_open());
        });
        // Cleared: only TV Guide and a Clear with nothing to clear.
        row.set(Vec::new());
        owner.run(|| {
            assert_eq!(at(), Some(0), "focus leaves Clear for TV Guide");
            store.command(PlayBarCommand::MoveStrip(1));
            assert_eq!(at(), Some(0));
            store.command(PlayBarCommand::PickStrip(Some(Item::Clear)));
            assert_eq!(picked.borrow().len(), 3, "Clear does nothing now");
            // The bar's own controls take its place.
            store.command(PlayBarCommand::Remote);
            assert!(store.shown() && !store.strip_open());
            assert_eq!(store.focus(), Some(Control::PlayPause));
        });
        // It hides as the bar does.
        row.set(vec![9, 7]);
        owner.run(|| {
            store.command(PlayBarCommand::OpenStrip);
            assert_eq!(at(), Some(1));
        });
        state.now_ms.set(state.now_ms.get() + 60_000);
        let pending_timeouts: Vec<_> = state.timeouts.borrow_mut().drain(..).collect();
        owner.run(|| {
            for (_, fire) in pending_timeouts {
                fire();
            }
            assert!(!store.shown() && !store.strip_open());
        });
        owner.dispose();
    }

    /// Clear acts on the history it empties, not on the channels shown:
    /// with only the channel playing, or only blocked channels, before
    /// this one, the strip has no channels and Clear still clears.
    #[test]
    fn clear_stays_while_the_history_holds_only_channels_the_strip_leaves_out() {
        use std::cell::RefCell;
        let rt = Runtime::default();
        let _entered = rt.enter();
        for (history, blocked) in [(vec![0_usize], false), (vec![0, 4], true)] {
            let picked = Rc::new(RefCell::new(Vec::new()));
            let picks = Rc::clone(&picked);
            let (owner, store) = create_root(|| {
                let mut hooks = PlayBarHooks {
                    recent_channels: Rc::new(move || history.clone()),
                    playing_channel: Rc::new(|| Some(0)),
                    strip_picked: Rc::new(move |pick| picks.borrow_mut().push(pick)),
                    ..hooks()
                };
                if blocked {
                    hooks.catalog =
                        Rc::new(|| Rc::new(BlocksFour) as Rc<dyn iptv_core::guide::Schedule>);
                }
                let store = PlayBarStore::new(
                    FakePlayBarPort {
                        state: Rc::new(FakePlayBarState::default()),
                    },
                    hooks,
                );
                store.bind_strip();
                store
            });
            owner.run(|| {
                assert!(store.strip_entries().is_empty(), "no channel to show");
                store.command(PlayBarCommand::OpenStrip);
                store.command(PlayBarCommand::MoveStrip(1));
                store.command(PlayBarCommand::PickStrip(None));
                assert_eq!(*picked.borrow(), [StripPick::Clear], "blocked: {blocked}");
            });
            owner.dispose();
        }
    }

    /// The strip is for live channels: not a replay, a recording, a movie
    /// or an episode; blocked channels are left out.
    #[test]
    fn the_strip_lists_live_channels_watched_before_but_not_blocked_ones() {
        let rt = Runtime::default();
        let _entered = rt.enter();
        let row = |hooks: PlayBarHooks| {
            let (owner, (entries, offered)) = create_root(|| {
                let store = PlayBarStore::new(
                    FakePlayBarPort {
                        state: Rc::new(FakePlayBarState::default()),
                    },
                    PlayBarHooks {
                        recent_channels: Rc::new(|| vec![4, 0, 6]),
                        ..hooks
                    },
                );
                (store.strip_entries(), store.strip_offered_untracked())
            });
            owner.dispose();
            let channels = entries
                .into_iter()
                .map(|(channel, _)| channel)
                .collect::<Vec<_>>();
            (channels, offered)
        };
        assert_eq!(row(hooks()), (vec![4, 6], true), "the playing one left out");
        assert_eq!(
            row(PlayBarHooks {
                pending_channel: Rc::new(|| Some(4)),
                ..hooks()
            }),
            (vec![4, 6], true),
            "a zap waiting to tune changes nothing"
        );
        assert_eq!(
            row(PlayBarHooks {
                catalog: Rc::new(|| Rc::new(BlocksFour) as Rc<dyn iptv_core::guide::Schedule>),
                ..hooks()
            }),
            (vec![6], true),
            "blocked channels are left out, as zapping skips them"
        );
        use crate::PlayingKind;
        for not_live in [
            PlayingKind::CatchUp,
            PlayingKind::Vod,
            PlayingKind::Recording,
            PlayingKind::Nothing,
        ] {
            let hooks = PlayBarHooks {
                playing_kind: Rc::new(move || not_live),
                ..hooks()
            };
            assert_eq!(row(hooks), (Vec::new(), false), "{not_live:?}");
        }
    }

    /// The synthetic guide with channel 4 blocked.
    struct BlocksFour;

    impl iptv_core::guide::Schedule for BlocksFour {
        fn channel_count(&self) -> usize {
            SyntheticSchedule.channel_count()
        }
        fn group_count(&self) -> usize {
            SyntheticSchedule.group_count()
        }
        fn group_start(&self, group: usize) -> usize {
            SyntheticSchedule.group_start(group)
        }
        fn program_at(&self, channel: usize, minute: i32) -> iptv_core::guide::Program {
            SyntheticSchedule.program_at(channel, minute)
        }
        fn programs_between(
            &self,
            channel: usize,
            from: i32,
            minutes: i32,
        ) -> Vec<iptv_core::guide::Program> {
            SyntheticSchedule.programs_between(channel, from, minutes)
        }
        fn catchup_days(&self, channel: usize) -> u8 {
            SyntheticSchedule.catchup_days(channel)
        }
        fn channel_name(&self, channel: usize) -> String {
            SyntheticSchedule.channel_name(channel)
        }
        fn group_label(&self, group: usize) -> iptv_core::guide::GroupName {
            SyntheticSchedule.group_label(group)
        }
        fn listing(
            &self,
            channel: usize,
            program: iptv_core::guide::Program,
        ) -> Option<iptv_core::guide::Listing> {
            SyntheticSchedule.listing(channel, program)
        }
        fn channel_key(&self, channel: usize) -> Option<String> {
            SyntheticSchedule.channel_key(channel)
        }
        fn channel_block(&self, channel: usize) -> iptv_core::organization::Block {
            if channel == 4 {
                iptv_core::organization::Block::Channel
            } else {
                iptv_core::organization::Block::None
            }
        }
    }
}
