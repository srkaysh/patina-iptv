//! Main-window selection effects and read-only playback facts.

use iptv_core::{live::Identity, parental::Target};
use iptv_presentation::{
    playback::{Decision, LiveHistoryTiming, Outcome, Reopen},
    playback_health::Phase,
};
use nsh_core::prelude::{Owner, batch, untracked};

use super::{Link, LiveTuneEpoch};
use crate::{
    Playback,
    kit::tune_ticket::{TuneGroup, TuneId, TuneIntent, TuneKind, TuneRequest},
    playback::player::PreparedOpen,
    stores::tune::{LiveHistory, SelectionStep},
};
use iptv_presentation::playback::tune::Event;

/// The one trigger for what follows an outcome (the Sports follow-up and the
/// deferred tile prompts). Every outcome reaches it here: the tune's own
/// steps and what it makes of the player's reports. Nothing else calls
/// `on_outcome`.
/// The holder has already consumed this transition. Deliver it directly
/// after releasing its borrow, including when admission finishes inline.
pub(crate) fn notify(ui: Owner, outcome: Option<Outcome<TuneId>>) {
    if ui.is_live() {
        untracked(|| {
            batch(|| {
                if let Some(outcome) = outcome {
                    super::listener::outcome(ui, outcome);
                }
                super::listener::wake_deferred_tile_prompts(ui);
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
    let abandoned =
        untracked(|| LiveTuneEpoch::of(ui)).and_then(|epoch| epoch.selection().abandoned);
    (crate::root::player::playback(ui) == Playback::Live
        && player
            .main()
            .health
            .with(|health| health.played() && abandoned != Some(health.session())))
    .then_some(key)
}

/// While a live start is provisional, Previous means the last channel that
/// earned history. Otherwise use the one before it. The history is the
/// player's, read as a tracked value; the start is the tune's.
pub(crate) fn previous_key(ui: Owner) -> Option<String> {
    let player = crate::root::player::try_player(ui)?;
    let provisional =
        untracked(|| LiveTuneEpoch::of(ui)).and_then(|epoch| epoch.selection().provisional);
    player.with_history(|history| {
        let current = history.current();
        if provisional
            .as_deref()
            .is_some_and(|pending| Some(pending) != current)
        {
            current
        } else {
            history.previous()
        }
        .map(str::to_owned)
    })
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
    LiveTuneEpoch::of(ui).and_then(|epoch| epoch.selection().starting) == Some(id)
}

/// Same-channel guide selections can use the already authorized live
/// stream. Register the choice before delivering its synchronous result.
pub(crate) fn reuse_guide(ui: Owner, channel: &Identity, register: impl FnOnce(TuneId)) -> bool {
    if crate::root::player::playback(ui) != Playback::Live
        || ready_key(ui)
            .and_then(|key| channel_identity(ui, &key))
            .as_ref()
            != Some(channel)
        || (ui.is_live() && LiveTuneEpoch::of(ui).is_some_and(|epoch| epoch.staged_on_main()))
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
    let session = crate::playback::player::main_session(ui);
    // C can still be waiting while the superseded B occupies the surface.
    // In that case Back restores A, just as it would during B's own start.
    let facts = epoch.selection();
    let displaced =
        facts.starting == Some(id) || session.is_some_and(|session| facts.abandoned(session));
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
        let facts = epoch.selection();
        crate::playback::player::main_session(ui) == session
            && facts.waiting.is_none()
            && facts.starting.is_none()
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

/// The previous live channel. `before` is the caller's step, run where the
/// guide's block has let the start through; it returns `false` when it took
/// the start elsewhere (Sports, for a game the channel played).
/// Boxed so that `enter_after` (generic over the step) does not instantiate
/// itself forever through this function.
pub(crate) fn previous_channel(ui: Owner, before: Box<dyn FnOnce() -> bool + '_>) -> bool {
    let Some(key) = previous_key(ui) else {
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
            before()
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

/// Carries out what a selection step decided, after its borrow is released:
/// the history entry it earned (the player writes it, if the channel is still
/// on screen), then the outcome.
pub(super) fn apply(ui: Owner, decision: Decision<TuneId, LiveHistory>) {
    if let Some(LiveHistory {
        key,
        group,
        keep_group,
    }) = decision.history
        && let Some(player) = crate::root::player::try_player(ui)
    {
        player.record_live_history(ui, key, group, keep_group);
    }
    notify(ui, decision.outcome);
}

/// The main surface's session reached `phase`: the choice bound to it
/// completes or ends.
pub(super) fn observe(ui: Owner, surface: usize, session: u64, phase: &Phase) {
    if surface != 0 {
        return;
    }
    if let Some(epoch) = LiveTuneEpoch::of(ui) {
        apply(
            ui,
            epoch
                .store
                .select(SelectionStep::Observe { session, phase }),
        );
    }
}

/// An explicit reopening moved the choice to a new session: its Sports
/// replay moves with it.
pub(super) fn continued(ui: Owner, surface: usize, previous: u64, next: u64, kind: Reopen) {
    if surface != 0 {
        return;
    }
    if let Some(epoch) = LiveTuneEpoch::of(ui) {
        epoch.store.select(SelectionStep::Rebind {
            previous,
            next,
            kind,
        });
    }
    super::listener::selection_continued(ui, previous, next);
}

/// The main surface left live play: its choice ends, and so does its binding.
pub(super) fn stop(ui: Owner, surface: usize) {
    if surface != 0 {
        return;
    }
    if let Some(epoch) = LiveTuneEpoch::of(ui) {
        notify(ui, epoch.store.select(SelectionStep::Stop).outcome);
    }
}

/// Starts the main surface: the player mints the session, the choice binds to
/// it, the player opens it. The bind stays between the two, so a start that
/// fails while it opens still ends the choice it was bound to. The session it
/// opened, `None` when the window has no player.
pub(crate) fn start_main(
    ui: Owner,
    channel: usize,
    playback: Playback,
    group: TuneGroup,
    request: TuneRequest,
    prepared: Option<PreparedOpen>,
) -> Option<u64> {
    let begun = crate::playback::player::begin_main(ui, channel, playback, || {
        crate::root::guide::command(ui, crate::root::guide::GuideCommand::ResetBrowsePlayback);
    })?;
    match request.kind {
        TuneKind::Select(timing) => {
            let history = begun
                .key
                .clone()
                .filter(|_| begun.live())
                .map(|key| live_history(ui, channel, group, key));
            if let Some(epoch) = LiveTuneEpoch::of(ui) {
                let step = SelectionStep::Bind {
                    id: request.id,
                    session: begun.session,
                    timing,
                    history,
                };
                apply(ui, epoch.store.select(step));
                if !begun.live() && epoch.selection().starting == Some(request.id) {
                    super::listener::selection_bound(ui, request.id);
                }
            }
        }
        TuneKind::Reopen(kind) => continued(ui, 0, begun.previous, begun.session, kind),
    }
    let session = begun.session;
    crate::playback::player::open_main(ui, begun, prepared);
    Some(session)
}

fn live_history(ui: Owner, channel: usize, group: TuneGroup, key: String) -> LiveHistory {
    let keep_group = matches!(group, TuneGroup::Continue);
    let group = match group {
        TuneGroup::Saved(group) => group,
        TuneGroup::Current | TuneGroup::Zap | TuneGroup::Continue => {
            use iptv_presentation::lists::Entry;

            let view = untracked(|| crate::guide::lists::view(ui));
            let catalog = &**view.catalog();
            let group = if view.list().row_of(channel).is_some() {
                match Entry::at(view.list().entry()) {
                    Entry::Group(group) => Some(group),
                    _ => None,
                }
            } else if matches!(group, TuneGroup::Zap) {
                iptv_core::lists::group_of(catalog, channel)
            } else {
                None
            };
            group.map(|index| catalog.group_key(index))
        }
    };
    LiveHistory {
        key,
        group,
        keep_group,
    }
}
