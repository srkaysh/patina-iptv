//! Main-window selection effects and read-only playback facts.

use iptv_core::{live::Identity, parental::Target};
use iptv_presentation::{
    playback::{LiveHistoryTiming, Outcome},
    playback_health::Phase,
};
use nsh_core::prelude::{Owner, batch, untracked};

use super::{Link, LiveTuneEpoch};
use crate::{
    Playback,
    kit::tune_ticket::{TuneGroup, TuneId, TuneIntent},
};
use iptv_presentation::playback::tune::Event;

/// The one trigger for what follows an outcome (the Sports follow-up and the
/// deferred tile prompts). Every outcome reaches it here: the tune's own
/// steps and the player's report. Nothing else calls `on_outcome`, so moving
/// the selection out of the player moves only its callers.
/// The holder has already consumed this transition. Deliver it directly
/// after releasing its borrow, including when admission finishes inline.
pub(crate) fn notify(ui: Owner, outcome: Option<Outcome<TuneId>>) {
    if ui.is_live() {
        untracked(|| {
            batch(|| {
                if let Some(outcome) = outcome {
                    crate::root::sports_watch::on_outcome(ui, outcome);
                }
                crate::root::sports_tune::wake_deferred_tile_prompts(ui);
            })
        });
    }
}

/// A playlist key alone can refer to a different channel after a refresh.
pub(crate) fn channel_identity(ui: Owner, key: &str) -> Option<Identity> {
    crate::root::shared::data_version(ui);
    let schedule = crate::wiring::runtime_owner::schedule();
    let row = schedule.find_channel(key)?;
    iptv_guide::combined::live_identity(&*schedule, row)
}

fn current_key(ui: Owner) -> Option<String> {
    crate::root::player::playing(ui)?;
    if crate::playback::on_demand::active(ui) {
        return None;
    }
    crate::root::player::try_player(ui)?.main().key.get()
}

pub(crate) fn current_channel(ui: Owner) -> Option<Identity> {
    channel_identity(ui, &current_key(ui)?)
}

/// Tracks the first live play and remains true while rebuffering.
pub(crate) fn played_live_key(ui: Owner) -> Option<String> {
    let key = current_key(ui)?;
    let player = crate::root::player::try_player(ui)?;
    (crate::root::player::playback(ui) == Playback::Live
        && player
            .main()
            .health
            .with(|health| health.played() && !player.abandoned(health.session())))
    .then_some(key)
}

pub(crate) fn previous_key(ui: Owner) -> Option<String> {
    crate::root::player::try_player(ui)?.previous_key()
}

fn ready_key(ui: Owner) -> Option<String> {
    let key = current_key(ui)?;
    let stream = crate::root::player::try_player(ui)?.main();
    (stream
        .health
        .with(|health| *health.phase() == Phase::Playing)
        && stream.native_published())
    .then_some(key)
}

pub(crate) fn ready_replay_key(ui: Owner) -> Option<String> {
    if crate::root::player::playback(ui) == Playback::Live {
        return None;
    }
    ready_key(ui)
}

pub(crate) fn starting(ui: Owner, id: TuneId) -> bool {
    crate::root::player::try_player(ui).and_then(|player| player.starting_selection()) == Some(id)
}

/// Same-channel guide selections can use the already authorized live
/// stream. Register the choice before delivering its synchronous result.
pub(crate) fn reuse_guide(ui: Owner, channel: &Identity, register: impl FnOnce(TuneId)) -> bool {
    if crate::root::player::playback(ui) != Playback::Live
        || ready_key(ui)
            .and_then(|key| channel_identity(ui, &key))
            .as_ref()
            != Some(channel)
        || crate::root::sports_tune::staged_on_main(ui)
    {
        return false;
    }
    let Some(epoch) = LiveTuneEpoch::of(ui).filter(|epoch| epoch.surface == 0) else {
        return false;
    };
    let Some(request) = super::begin(ui, LiveHistoryTiming::OnFirstReady) else {
        return false;
    };
    register(request.id);
    epoch.reuse_selection(request.id, || {})
}

/// Snapshot of the live channel playing before a Sports switch began.
/// Carrying both the playlist key and its resolved [`Identity`] lets Back
/// and hub-return checks reject stale keys after a playlist refresh.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PriorLive {
    key: String,
    channel: Identity,
}

impl PriorLive {
    /// Captures the currently played live channel when its playlist key still
    /// resolves to a live identity.
    pub(crate) fn capture(ui: Owner) -> Option<Self> {
        let key = played_live_key(ui)?;
        let channel = channel_identity(ui, &key)?;
        Some(Self { key, channel })
    }

    #[cfg(test)]
    pub(crate) fn from_parts(key: String, channel: Identity) -> Self {
        Self { key, channel }
    }

    /// Returns the captured playlist key only if it still resolves to the
    /// exact same channel identity.
    pub(crate) fn valid_key(&self, ui: Owner) -> Option<&str> {
        (channel_identity(ui, &self.key).as_ref() == Some(&self.channel))
            .then_some(self.key.as_str())
    }

    fn valid_channel(&self, ui: Owner) -> Option<(&str, &Identity)> {
        self.valid_key(ui).map(|key| (key, &self.channel))
    }
}

/// Back and disabling the requesting feature abandon only that choice.
/// A staged reservation is still owned by admission. After publication
/// the active session owns restoration instead.
pub(crate) fn cancel(ui: Owner, id: TuneId, prior: Option<PriorLive>) {
    let Some(epoch) = LiveTuneEpoch::of(ui).filter(|epoch| epoch.continues(id)) else {
        return;
    };
    let Some(player) = crate::root::player::try_player(ui) else {
        return;
    };
    let session = crate::playback::player::main_session(ui);
    // C can still be waiting while the superseded B occupies the surface.
    // In that case Back restores A, just as it would during B's own start.
    let displaced = player.starting_selection() == Some(id)
        || session.is_some_and(|session| player.abandoned(session));
    // The prior channel, asked for by the state when the choice displaced
    // a stream: answers whether nothing replaced the displaced session.
    let try_prior = || {
        if session.is_none() || crate::playback::player::main_session(ui) != session {
            return false;
        }
        if let Some(prior) = &prior
            && let Some((key, channel)) = prior.valid_channel(ui)
            && crate::wiring::runtime_owner::runtime()
                .parental_allowed(&Target::live(channel.source, &channel.channel))
            && let Some(row) = crate::wiring::runtime_owner::schedule().find_channel(key)
        {
            super::tune(ui, row, Playback::Live, TuneGroup::Continue);
        }
        // A missing or newly locked preview must not let an abandoned source
        // publish. Never stop a replacement, including one waiting for a PIN.
        crate::playback::player::main_session(ui) == session
            && !player.waiting_for_admission()
            && player.starting_selection().is_none()
    };
    epoch.send_with(
        Event::Back {
            ticket: id.origin.get(),
            displaced,
            main_session: session,
        },
        Link {
            runtime: None,
            prior: Some(&try_prior),
        },
    );
}

/// Prefer the remembered game on the previous live channel.
pub(crate) fn previous_channel(ui: Owner) -> bool {
    let Some(key) = crate::root::player::player(ui).previous_key() else {
        return false;
    };
    let Some(channel) = crate::wiring::runtime_owner::schedule().find_channel(&key) else {
        return false;
    };
    let started = super::enter_after(
        ui,
        TuneIntent::Channel {
            channel,
            playback: Playback::Live,
            group: TuneGroup::Current,
        },
        || {
            crate::guide::lists::show_channel(ui, channel);
            // A game its channel played comes back as a game, through the
            // game's own path (its banner shows once it plays).
            !crate::root::sports_watch::previous(ui, &key)
        },
    );
    if started {
        crate::root::panels::present_started(
            ui,
            crate::root::panels::Started::Switch { touched: false },
        );
    }
    started
}
