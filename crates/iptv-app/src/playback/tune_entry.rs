//! How a playback path starts a tune: [`request_tune`] hands a [`TuneIntent`]
//! to the window's player listener (wired to `live_tune::enter` by the
//! window), so a path names an intent, not the tune owner.

use nsh_core::prelude::Owner;

use crate::Playback;
use crate::kit::tune_ticket::{TuneGroup, TuneIntent};

/// Starts a tune through the window's entry. A window without a player
/// store tunes nothing.
pub(crate) fn request_tune(owner: Owner, intent: TuneIntent) {
    crate::root::player::request_start(owner, intent);
}

/// Starts `channel` live or from the archive.
pub(crate) fn tune_channel(owner: Owner, channel: usize, playback: Playback, group: TuneGroup) {
    request_tune(
        owner,
        TuneIntent::Channel {
            channel,
            playback,
            group,
        },
    );
}

/// Starts the channel startup resume restored, live, in the group the
/// startup record saved for it (`None`: it had none).
pub(crate) fn resume_channel(owner: Owner, channel: usize, group: Option<String>) {
    tune_channel(owner, channel, Playback::Live, TuneGroup::Saved(group));
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use iptv_nav::{Action, Press, RemoteKey};

    use super::*;
    use crate::root::player::{PlayerCommand, PlayerListener};
    use crate::stores::fakes::playback_controllers_tests::{
        FixtureStores,
        seeded::{SeedOptions, run_seeded_async},
    };

    /// What a recording entry saw: the channel, playback and group of each
    /// channel tune, and a marker for each Last Channel request.
    type Seen = Rc<RefCell<Vec<String>>>;

    fn record(intent: &TuneIntent, seen: &Seen) {
        seen.borrow_mut().push(match intent {
            TuneIntent::Channel {
                channel,
                playback,
                group,
            } => format!(
                "tune {channel} {} {}",
                if matches!(playback, Playback::Live) {
                    "live"
                } else {
                    "catch-up"
                },
                match group {
                    TuneGroup::Current => "current",
                    TuneGroup::Zap => "zap",
                    TuneGroup::Continue => "continue",
                    TuneGroup::Saved(_) => "saved",
                }
            ),
            TuneIntent::LastChannel => "last-channel".to_owned(),
            TuneIntent::GoLive => "go-live".to_owned(),
        });
    }

    /// The player's own paths (Go Live, Last Channel, a caller's tune) reach
    /// the tune only through the window's entry: with a recording entry and
    /// no tune owner built they ask for the same intents the owner would get.
    #[test]
    fn the_players_paths_run_with_a_recording_entry_and_no_tune_owner() {
        run_seeded_async(SeedOptions::default(), |env| {
            Box::pin(async move {
                let seen: Seen = Rc::default();
                let sink = Rc::clone(&seen);
                let fx = FixtureStores::with_listener(Rc::clone(&env.runtime), move |wired| {
                    PlayerListener {
                        start: Rc::new(move |intent| record(&intent, &sink)),
                        ..wired
                    }
                });
                let ui = fx.owner;
                assert!(
                    crate::root::live_tune::LiveTuneEpoch::of(ui).is_none(),
                    "no tune owner is built"
                );

                // Go Live needs a catch-up of a playing channel to act.
                fx.player_store.command(PlayerCommand::SetPlaying(Some(4)));
                fx.player_store
                    .command(PlayerCommand::SetPlayback(Playback::CatchUp {
                        window: None,
                        start: 60,
                        offset: 0,
                    }));
                request_tune(ui, TuneIntent::GoLive);
                crate::playback::player_keys::apply(
                    ui,
                    RemoteKey::Back,
                    Press::Short,
                    Action::LastChannel,
                    false,
                );
                tune_channel(ui, 9, Playback::Live, TuneGroup::Current);

                assert_eq!(
                    *seen.borrow(),
                    ["go-live", "last-channel", "tune 9 live current"]
                );
            })
        });
    }

    /// A window that never built a tune owner tunes nothing and does not
    /// panic.
    #[test]
    fn a_window_without_an_entry_tunes_nothing() {
        run_seeded_async(SeedOptions::default(), |env| {
            Box::pin(async move {
                let fx = FixtureStores::new(Rc::clone(&env.runtime));
                tune_channel(fx.owner, 3, Playback::Live, TuneGroup::Current);
                request_tune(fx.owner, TuneIntent::LastChannel);
                assert_eq!(crate::root::player::playing_untracked(fx.owner), None);
            })
        });
    }
}
