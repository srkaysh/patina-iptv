//! What OK does on a panel's channel row (`watch_now`), characterized: the
//! channel now, as any channel plays, or the game through its admission
//! (logic plan wave 2, row L-047). Synthetic data only.

use std::rc::Rc;

use iptv_core::sports::{Event, EventKey, EventStatus, Interval, LeagueKey, WatchStatus};
use iptv_runtime::sports::{SportsOption, SportsSnapshot};

use super::*;
use crate::root::live_tune::LiveTuneEpoch;
use crate::stores::fakes::playback_controllers_tests::{
    FixtureStores,
    seeded::{SeedOptions, run_seeded_async},
};
use crate::stores::shared::SharedCommand;

/// Whether OK on a confirmed channel's row tunes the channel at once (the
/// game is not watched as one).
fn tunes_the_channel(status: EventStatus, kickoff: i64, on_air: bool) -> bool {
    let tuned = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let out = std::sync::Arc::clone(&tuned);
    run_seeded_async(SeedOptions::default(), move |env| {
        Box::pin(async move {
            let fx = FixtureStores::new(Rc::clone(&env.runtime));
            let ui = fx.owner;
            crate::root::shared::apply(ui, SharedCommand::SetLibraryShown(Some(env.source_id)));
            ui.run(|| {
                LiveTuneEpoch::new(0).provide();
                crate::root::sports_tune::provide(ui);
                crate::root::sports_watch::provide(ui);
            });
            let now = now_unix();
            let channel = iptv_guide::combined::live_identity(&*env.runtime.schedule(), 1)
                .expect("seeded channel identity");
            let airing = if on_air {
                Interval::new(now - 900, now + 3_600)
            } else {
                Interval::new(now + 900, now + 3_600)
            }
            .expect("valid airing");
            let event = Event {
                key: EventKey("generated-game".into()),
                league: LeagueKey("generated-league".into()),
                participants: Vec::new(),
                interval: Interval::new(now + kickoff, now + kickoff + 3_600),
                status,
                scores: None,
            };
            let option = WatchOption {
                event: event.key.clone(),
                channel,
                airing,
                revision: "revision-1".into(),
                name: "Generated channel".into(),
                status: WatchStatus::Confirmed,
            };
            ui.run(|| {
                let mut snapshot = SportsSnapshot::default();
                snapshot.events = vec![event];
                snapshot.options = vec![SportsOption::without_evidence(option.clone())];
                let index = signal(Some(Rc::new(snapshot)));
                watch_now(ui, stored(None), index, true, option, PlaybackIntent::Live);
            });
            out.store(
                crate::root::player::playing_untracked(ui) == Some(1),
                std::sync::atomic::Ordering::SeqCst,
            );
            fx.dispose();
        })
    });
    tuned.load(std::sync::atomic::Ordering::SeqCst)
}

#[test]
fn ok_tunes_the_channel_until_the_listed_start() {
    assert!(tunes_the_channel(EventStatus::Scheduled, 600, true));
    assert!(tunes_the_channel(EventStatus::Scheduled, 600, false));
    assert!(tunes_the_channel(EventStatus::Scheduled, -600, false));
}

/// A called-off game whose listed start has not come: OK still tunes the
/// channel.
#[test]
fn ok_tunes_the_channel_of_a_called_off_game() {
    assert!(tunes_the_channel(EventStatus::Canceled, 600, true));
    assert!(tunes_the_channel(EventStatus::Postponed, 600, true));
}

/// Once the listed start has passed and the airing confirms it, the game goes
/// to Sports' admission, whatever its status says.
#[test]
fn ok_takes_a_started_game_to_its_admission() {
    assert!(!tunes_the_channel(EventStatus::Scheduled, -600, true));
    assert!(!tunes_the_channel(EventStatus::Live, -600, true));
    assert!(!tunes_the_channel(EventStatus::Canceled, -600, true));
}
