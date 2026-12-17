//! What OK does on a panel's channel row (`watch_now`), characterized: the
//! channel now, as any channel plays, or the game through its admission
//! (logic plan wave 2, row L-047). Synthetic data only.

use std::rc::Rc;
use std::sync::{Arc, Mutex};

use iptv_core::sports::{Event, EventKey, EventStatus, Interval, LeagueKey, WatchStatus};
use iptv_runtime::sports::{SportsOption, SportsSnapshot};

use super::*;
use crate::root::live_tune::LiveTuneEpoch;
use crate::stores::fakes::playback_controllers_tests::{
    FixtureStores,
    seeded::{SeedOptions, run_seeded_async},
};
use crate::stores::shared::SharedCommand;

/// What OK on a channel's row left behind, read as soon as it returns.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Pressed {
    /// The channel was tuned as any channel is.
    tuned: bool,
    /// The game handed to the player, and whether it will be asked about.
    game: Option<(EventKey, bool)>,
}

const CHANNEL: (bool, Option<bool>) = (true, None);
const ADMISSION: (bool, Option<bool>) = (false, Some(false));
const ASKED_ABOUT: (bool, Option<bool>) = (true, Some(true));

fn ok_on_a_row(
    proof: WatchStatus,
    status: EventStatus,
    kickoff: i64,
    on_air: bool,
) -> (bool, Option<bool>) {
    let pressed = Arc::new(Mutex::new(None));
    let out = Arc::clone(&pressed);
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
                status: proof,
            };
            ui.run(|| {
                let mut snapshot = SportsSnapshot::default();
                snapshot.events = vec![event];
                snapshot.options = vec![SportsOption::without_evidence(option.clone())];
                let index = signal(Some(Rc::new(snapshot)));
                provide_context(SearchIndex(index));
                watch_now(ui, stored(None), index, true, option, PlaybackIntent::Live);
            });
            *out.lock().expect("result slot") = Some(Pressed {
                tuned: crate::root::player::playing_untracked(ui) == Some(1),
                game: crate::root::sports_watch::pending_choice_for_test(ui),
            });
            fx.dispose();
        })
    });
    let pressed = pressed
        .lock()
        .expect("result slot")
        .take()
        .expect("the press ran");
    if let Some((event, _)) = &pressed.game {
        assert_eq!(event.0, "generated-game");
    }
    (pressed.tuned, pressed.game.map(|(_, ask)| ask))
}

fn ok_on_a_verified_row(status: EventStatus, kickoff: i64, on_air: bool) -> (bool, Option<bool>) {
    ok_on_a_row(WatchStatus::Confirmed, status, kickoff, on_air)
}

#[test]
fn ok_tunes_the_channel_until_the_listed_start() {
    for (kickoff, on_air) in [(600, true), (600, false), (-600, false)] {
        assert_eq!(
            ok_on_a_verified_row(EventStatus::Scheduled, kickoff, on_air),
            CHANNEL
        );
    }
}

/// A called-off game whose listed start has not come: OK still tunes the
/// channel.
#[test]
fn ok_tunes_the_channel_of_a_called_off_game() {
    for status in [EventStatus::Canceled, EventStatus::Postponed] {
        assert_eq!(ok_on_a_verified_row(status, 600, true), CHANNEL);
    }
}

/// Once the listed start has passed and the airing confirms it, the game goes
/// to Sports' admission, whatever its status says.
#[test]
fn ok_takes_a_started_game_to_its_admission() {
    for status in [
        EventStatus::Scheduled,
        EventStatus::Live,
        EventStatus::Canceled,
    ] {
        assert_eq!(ok_on_a_verified_row(status, -600, true), ADMISSION);
    }
}

/// A channel that may be showing the game is tuned and asked about.
#[test]
fn ok_tunes_a_possible_channel_to_ask_about_it() {
    assert_eq!(
        ok_on_a_row(WatchStatus::Possible, EventStatus::Scheduled, -600, true),
        ASKED_ABOUT
    );
}
