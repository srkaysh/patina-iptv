//! Games over full-screen video. Every way a game starts over the video
//! (the Sports hub, the strip's live games, Right back to the previous
//! game, the kickoff message, "No, try…") comes through here, and from
//! here through one of the two admissions that ask for the PIN: a
//! verified airing through `sports_tune` (evidence, PIN and capacity), a
//! channel nobody verified through `live_tune`, as any channel.
//!
//! The game stays with its channel's entry in the player's history, so
//! the previous channel returns to it as a game. What the player shows of
//! the game (`GameOnScreen`), the strip's live games (`LiveGames`) and
//! the "Is this…?" card read this window's state; the viewer's answers
//! ("Confirmed on this TV") live in the runtime, for this game only and
//! on this installation ([`confirm`], [`unconfirm`], [`is_confirmed`]).

use iptv_core::sports::{
    Event, EventKey, EventStatus, Interval, Matchup, VenueRole, WatchOption, WatchStatus,
    leagues::GameNoun,
};
use iptv_core::{live::Identity, parental::Target};
use iptv_presentation::playback::{LiveHistoryTiming, Outcome};
use iptv_runtime::{
    Runtime,
    sports::{GuideCandidateReason, SportsOption},
};
use nsh_core::prelude::*;

use crate::kit::i18n::{tr, trf};
use crate::kit::listing_labels::PlaybackTitle;
use crate::kit::sports_words::{SpokenMatchup, fixture_noun, label_with_lock};
use crate::kit::tune_ticket::TuneId;
use crate::root::live_tune::{PriorLive, channel_identity, played_live_key, tune_registered};
use crate::root::sports_tune::SportsPlaybackAction;
use crate::shell::input::InputOwner;
use crate::stores::sports::{Choice, ChoiceOrder};
use crate::{Playback, ViewMode};
use iptv_presentation::sports::score_privacy::{
    Window, WindowFacts, replay_protected, window_privacy,
};
use iptv_presentation::sports::watching::{GameOnScreen, GameState, LiveGame, LiveGames, Sure};
use iptv_presentation::sports::{
    MatchupLabels, OVERTIME_SECONDS, Try, candidate, live_now, matchup_title, shown_status,
};

#[cfg(test)]
#[path = "sports_watch/pending_order/tests.rs"]
mod pending_order_tests;

#[cfg(test)]
mod selection_orders_tests;

mod airing;
pub(crate) use airing::{
    can_reuse, event_playing, has_publication, holds, mark_event, reopen, replay_kickoff,
    retry_channel, start_game_on_main, start_game_on_tile,
};

#[cfg(test)]
mod airing_orders_tests;

/// The channels whose game the window remembers, newest last.
const REMEMBERED: usize = 16;

/// Where a game start came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum From {
    /// The Sports hub: Back from full screen returns there.
    Hub { fullscreen: bool },
    /// Over the video (the strip, the previous channel, "No, try…"): it
    /// returns where the game it replaced would have.
    Player,
    /// The kickoff message.
    Kickoff,
    /// A channel row of the game panel: at once, full screen. Back
    /// returns to the hub when the panel was opened there.
    Panel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FixtureReplay {
    Kickoff(i64),
    ProgrammeStart,
}

impl FixtureReplay {
    fn applied(self, ui: Owner) -> Self {
        let Playback::CatchUp {
            start,
            offset,
            window,
        } = crate::root::player::playback(ui)
        else {
            return Self::ProgrammeStart;
        };
        let opened_at = window.map_or_else(
            || iptv_core::guide::unix_of(&*crate::wiring::runtime_owner::schedule(), start),
            |window| window.start,
        ) + i64::from(offset);
        if self == Self::Kickoff(opened_at) {
            self
        } else {
            Self::ProgrammeStart
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Game {
    event: EventKey,
    title: String,
    speech: Option<SpokenMatchup>,
    matchup: Option<MatchupLabels>,
    option: WatchOption,
    guide_reason: Option<GuideCandidateReason>,
    fixture_replay: Option<FixtureReplay>,
    /// An unverified game's candidate channels, in order ("No, try…").
    candidates: Vec<WatchOption>,
    from_hub: bool,
}

/// The "Is this…?" card's buttons, in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Answer {
    /// Hides the card; the badge stays (focused when it opens).
    Later,
    /// Saves "this game is on this channel", on this TV, with undo.
    Yes,
    /// Tries the next candidate channel.
    No,
}

const ANSWERS: [Answer; 3] = [Answer::Later, Answer::Yes, Answer::No];

#[derive(Clone, Debug, PartialEq, Eq)]
struct Asking {
    /// The playlist channel the card asks about.
    channel: Identity,
    focus: Answer,
    overlap: bool,
    announced: bool,
}

/// What the "Is this…?" card shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Question {
    pub league: Option<iptv_core::sports::LeagueKey>,
    pub title: String,
    pub channel: String,
    pub explanation: Option<String>,
    pub overlaps: bool,
    /// The channel's own wording when different from the matchup.
    pub listing: Option<String>,
    pub early_start: Option<i64>,
    pub guide_candidate: bool,
    /// The next candidate's channel name, for "No, try…".
    pub next: Option<String>,
    pub focus: Answer,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fullscreen {
    Direct,
    WithPlayingPanel,
}

/// A game start not yet playing: its channel takes the game only once it
/// plays through the tune this start made, so a start refused (PIN
/// canceled, no capacity) or overtaken (a newer tune, a cancel) leaves
/// nothing behind.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Selection {
    game: Game,
    /// Asks "Is this…?" once it plays.
    ask: bool,
    overlap: bool,
    /// Goes full screen once it plays.
    fullscreen: Option<Fullscreen>,
    /// A replay (from kickoff): it plays from the archive, so it only goes
    /// full screen; the game over video is a live one.
    replay: bool,
}

#[derive(Clone, PartialEq, Eq)]
struct Pending {
    id: TuneId,
    selection: Selection,
    /// Last live preview to which Back can return during a switch.
    prior_live: Option<PriorLive>,
}

/// The choice outlives a particular native session, including a pending
/// seek that waits for admission while the same replay reauthorizes.
#[derive(Clone, PartialEq, Eq)]
struct Replay {
    choice: TuneId,
    session: u64,
    game: Game,
}

#[derive(Clone, Copy)]
struct Watch {
    /// The game each playlist channel plays, newest last.
    games: Signal<Vec<Game>>,
    // Replay labels also depend on pending metadata before Ready.
    pending: Signal<Option<Pending>>,
    /// The selected replay owns its native session, including after a seek.
    replay: Signal<Option<Replay>>,
    /// The playlist channel last seen playing on the main player.
    last: Stored<Option<Identity>>,
    asking: Signal<Option<Asking>>,
    /// Moves as this window confirms or takes back an answer.
    answers: Signal<u64>,
    /// A change of game or playlist channel in full screen is announced.
    shown: Stored<Option<(Identity, EventKey)>>,
    /// A timed PIN grant can expire while the strip is open.
    access_tick: Signal<u64>,
    /// The game each surface opened, valid while its session lasts.
    airing: Stored<airing::Records>,
}

impl Watch {
    fn bind_replay(self, ui: Owner, choice: TuneId, mut game: Game) {
        if let Some(session) = crate::playback::player::main_session(ui) {
            game.fixture_replay = game.fixture_replay.map(|replay| replay.applied(ui));
            self.replay.set(Some(Replay {
                choice,
                session,
                game,
            }));
        }
    }

    fn session_for(self, choice: TuneId) -> Option<u64> {
        self.replay.with_untracked(|slot| {
            let replay = slot.as_ref()?;
            (replay.choice == choice).then_some(replay.session)
        })
    }

    fn transfer(self, previous: u64, session: u64) {
        if previous != session
            && self.replay.with_untracked(|slot| {
                slot.as_ref()
                    .is_some_and(|replay| replay.session == previous)
            })
        {
            self.replay.update(|slot| {
                if let Some(replay) = slot {
                    replay.session = session;
                }
            });
        }
    }

    /// Admission may complete after this choice has already reauthorized.
    fn seek_admitted(self, choice: TuneId, session: u64) {
        if let Some(previous) = self.session_for(choice) {
            self.transfer(previous, session);
        }
    }

    fn take(self, id: TuneId) -> Option<Selection> {
        let mut pending = None;
        self.pending
            .update(|slot| pending = slot.take_if(|p| p.id == id));
        pending.map(|p| p.selection)
    }
}

fn state(ui: Owner) -> Option<Watch> {
    ui.run(use_context::<Watch>)
}

/// Installs the window's games over video (with the Sports hub).
pub(crate) fn provide(ui: Owner) {
    let watch = Watch {
        games: signal(Vec::new()),
        pending: signal(None),
        replay: signal(None),
        last: stored(None),
        asking: signal(None),
        answers: signal(0),
        shown: stored(None),
        access_tick: signal(0),
        airing: stored(airing::records()),
    };
    provide_context(watch);
    let _access_timer = set_interval(std::time::Duration::from_secs(1), move || {
        if crate::root::play_bar::strip_open(ui) {
            watch
                .access_tick
                .update(|tick| *tick = tick.wrapping_add(1));
        }
    });
    let fullscreen = computed(move || crate::root::chrome::mode(ui) == ViewMode::Fullscreen);
    effect(move || {
        if fullscreen.get()
            && let Some(store) = untracked(|| crate::root::sports::store(ui))
        {
            store.clear_score_reveals();
        }
    });
    let on_screen = computed(move || {
        checking_game(ui)
            .filter(|(_, game)| {
                !replaying(ui)
                    || watch.asking.with(|asking| {
                        asking
                            .as_ref()
                            .is_some_and(|asking| asking.channel == game.option.channel)
                    })
            })
            .map(|(_, game)| {
                let channel = channel_name(ui, &game.option);
                let unsure = sure(ui, &game) == Sure::Unsure;
                let title = game
                    .speech
                    .as_ref()
                    .map_or(game.title, SpokenMatchup::label);
                (game.option.channel, game.event, title, (channel, unsure))
            })
    });
    let question_visible = computed(move || question(ui).is_some());
    effect(move || {
        let now = on_screen.get();
        let mode = crate::root::chrome::mode(ui);
        let question_visible = question_visible.get();
        let asking = watch.asking.get();
        untracked(|| {
            if now.is_some() && mode != ViewMode::Fullscreen {
                return;
            }
            let seen = now
                .as_ref()
                .map(|(key, event, _, _)| (key.clone(), event.clone()));
            let new_game = watch.shown.with(|shown| {
                let changed = *shown != seen;
                *shown = seen;
                changed
            });
            let Some((key, _, game, (channel, unsure))) = now else {
                return;
            };
            let asking = asking.filter(|asking| asking.channel == key);
            let question = asking
                .as_ref()
                .filter(|asking| question_visible && !asking.announced)
                .map(|asking| {
                    watch.asking.update(|current| {
                        if let Some(current) = current {
                            current.announced = true;
                        }
                    });
                    format!(
                        "{} {}",
                        trf("Is this {game}?", &[("game", (&game).into())]),
                        answer_label(ui, asking.focus),
                    )
                });
            if !new_game {
                if let Some(question) = question {
                    announce_for_accessibility(question);
                }
                return;
            }
            log::info!("iptv sports: game on screen ({mode:?})");
            // How sure, and the card's question with its focused answer,
            // in the same announcement as the switch.
            let mut said = trf(
                "Now playing {game} on {channel}",
                &[("game", (&game).into()), ("channel", (&channel).into())],
            );
            if unsure {
                said = format!("{said}, {}", tr("Not verified"));
            }
            if let Some(question) = question {
                said = format!("{said}. {question}");
            }
            announce_for_accessibility(said);
            if crate::root::channels_list::is_open_untracked(ui) {
                // An ordinary zap can show its banner before the remembered game is recognized.
                if crate::root::panels::shown_untracked(ui)
                    == iptv_presentation::panels::Shown::Banner
                {
                    crate::root::panels::command(ui, crate::root::panels::PanelCommand::Hide);
                }
            } else if asking.is_none() {
                // Full screen: the effect returned above otherwise.
                crate::root::panels::present_started(
                    ui,
                    crate::root::panels::Started::Switch { touched: false },
                );
            }
        });
    });
}

/// A game belongs to the successful choice. A channel-only retry cannot
/// answer an earlier game's question or promote its layout.
pub(super) fn on_outcome(ui: Owner, outcome: Outcome<TuneId>) {
    let Some(watch) = state(ui) else { return };
    let selection = match outcome {
        Outcome::Ended(id) => {
            watch.take(id);
            return;
        }
        Outcome::Started(id) | Outcome::Reused(id) => {
            watch.take(id).map(|selection| (id, selection))
        }
        Outcome::Recovered => None,
    };
    let Some(channel) = crate::root::live_tune::current_channel(ui) else {
        return;
    };
    let live = crate::root::player::playback(ui) == Playback::Live;
    let selection = selection.filter(|(_, selection)| {
        selection.game.option.channel == channel
            && selection.replay != live
            && crate::root::sports::store(ui).is_some()
    });
    if live {
        let previous = watch.last.with(|last| last.replace(channel.clone()));
        if selection.is_none() && previous.as_ref() != Some(&channel) {
            ordinary_channel(ui, watch, &channel);
        }
    }
    if let Some((id, selection)) = selection {
        commit(ui, watch, id, selection);
    } else {
        let current_session = crate::playback::player::main_session(ui);
        if watch.replay.with_untracked(|replay| {
            replay.as_ref().is_some_and(|replay| {
                replay.game.option.channel != channel || current_session != Some(replay.session)
            })
        }) {
            watch.replay.set(None);
        }
    }
}

/// A channel reached through ordinary Live TV keeps its remembered game
/// only while the guide still verifies it. Back then belongs to Live TV.
fn ordinary_channel(ui: Owner, watch: Watch, channel: &Identity) {
    let now = now();
    let store = crate::root::sports::store(ui);
    let verified = |game: &Game| {
        store.is_some_and(|store| {
            store
                .choices(&game.event, ChoiceOrder::SNAPSHOT)
                .iter()
                .any(|choice| {
                    choice.in_schedule
                        && &choice.option.channel == channel
                        && choice.option.confirms_live(&game.event, now)
                })
        })
    };
    watch.games.update(|games| {
        games.retain(|game| &game.option.channel != channel || verified(game));
        for game in games
            .iter_mut()
            .filter(|game| &game.option.channel == channel)
        {
            game.from_hub = false;
        }
    });
}

/// Give an explicit late-join choice its full-screen layout as soon as
/// its admitted source is published. Ready still commits the game and
/// shows the playing panel.
pub(crate) fn admitted(ui: Owner, option: &WatchOption, id: TuneId) {
    let Some(watch) = state(ui) else { return };
    let fullscreen = watch.pending.with(|slot| {
        slot.as_ref().is_some_and(|pending| {
            pending.id == id
                && pending.selection.game.option == *option
                && pending.selection.fullscreen == Some(Fullscreen::WithPlayingPanel)
        })
    });
    if fullscreen {
        enter_fullscreen(ui);
    }
}

/// Protect the archive when its exact choice binds to the main player.
/// Failure or a canceled replacement can leave it on screen before Ready.
/// Only a successful choice commits navigation and prompts.
pub(crate) fn bind_replay(ui: Owner, id: TuneId) {
    let Some(watch) = state(ui) else { return };
    let game = watch.pending.with_untracked(|slot| {
        let pending = slot.as_ref()?;
        (pending.id == id && pending.selection.replay).then(|| pending.selection.game.clone())
    });
    if let Some(mut game) = game {
        game.from_hub = false;
        watch.bind_replay(ui, id, game);
    }
}

fn commit(ui: Owner, watch: Watch, id: TuneId, selection: Selection) {
    let Selection {
        game,
        ask,
        overlap,
        fullscreen,
        replay,
    } = selection;
    let channel = game.option.channel.clone();
    let replay_banner = replay && game.fixture_replay.is_some();
    let allow_question = !replay || game.option.status == WatchStatus::Possible;
    if replay {
        watch.bind_replay(ui, id, game);
    } else {
        watch.replay.set(None);
        remember(ui, watch, game);
    }
    if allow_question {
        if ask {
            watch.asking.set(Some(Asking {
                channel,
                focus: Answer::Later,
                overlap,
                announced: false,
            }));
        } else if watch
            .asking
            .with_untracked(|asking| asking.as_ref().is_some_and(|a| a.channel == channel))
        {
            watch.asking.set(None);
        }
    }
    // Deliberately not `present_started`: `Direct` is full screen then the
    // play bar hidden, with no panel, and only this function does that (a
    // `Started` variant would serve one caller); the replay banner below
    // depends on the game's fixture start. Pinned by `pending_order` tests.
    match fullscreen {
        Some(Fullscreen::Direct) => {
            enter_fullscreen(ui);
            crate::root::play_bar::hide(ui);
        }
        Some(Fullscreen::WithPlayingPanel) => {
            crate::root::panels::present_started(ui, crate::root::panels::Started::Watch)
        }
        None => {}
    }
    if fullscreen.is_some() && replay_banner && !ask {
        crate::root::panels::command(ui, crate::stores::panels::PanelCommand::ShowBanner);
    }
}

/// Snapshot the previous channel before retiring its tune. Install the
/// selected game as soon as admission allocates its ID, before dispatch.
fn registration(ui: Owner, selection: Selection) -> impl FnOnce(TuneId) {
    let watch = state(ui);
    let prior_live = untracked(|| {
        PriorLive::capture(ui).or_else(|| {
            watch?
                .pending
                .with(|slot| slot.as_ref()?.prior_live.clone())
        })
    });
    move |id| {
        if let Some(watch) = watch {
            watch.pending.set(Some(Pending {
                id,
                selection,
                prior_live,
            }));
        }
    }
}

/// The game a press has handed to the player and is waiting for, and
/// whether it will be asked about.
#[cfg(test)]
pub(crate) fn pending_choice_for_test(ui: Owner) -> Option<(EventKey, bool)> {
    state(ui)?.pending.with_untracked(|slot| {
        let selection = &slot.as_ref()?.selection;
        Some((selection.game.event.clone(), selection.ask))
    })
}

/// Disabling Sports may already have hidden its store. The window still
/// owns the pending choice, and only that exact choice may be abandoned.
pub(crate) fn abandon(ui: Owner) {
    if let Some(watch) = state(ui)
        && let Some((id, prior)) = watch.pending.with_untracked(|slot| {
            let pending = slot.as_ref()?;
            Some((pending.id, pending.prior_live.clone()))
        })
    {
        crate::root::live_tune::cancel(ui, id, prior);
    }
    crate::root::sports_tune::cancel(ui);
}

/// Abandons unpublished Sports admission work without cancelling an already
/// published preview that the viewer is promoting to fullscreen.
pub(crate) fn abandon_unstarted(ui: Owner) {
    cancel_admission(ui, PublishedChoice::Keep);
}

/// Retires any pending Sports choice before handing off directly to a normal
/// channel tune, without restoring `prior_live`, tearing down an already
/// published preview of that channel, or retiring an in-flight foreground
/// reauthorization.
fn hand_off_to_channel(ui: Owner) {
    cancel_admission(ui, PublishedChoice::HandOff);
}

/// What follows leaving the pending Sports choice. The caller names the
/// variant; `leave_pending` reads every fact the variant depends on itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Next {
    /// Show the video: the viewer returns from the hub to what is playing.
    ReturnToVideo,
    /// Sports was turned off. The caller closes the hub afterwards: it owns
    /// the store, and the order (abandon, then close) is what resumes or
    /// stops the predecessor correctly.
    Disabled,
    /// A pre-kickoff pick: the channel (this row) tunes like any channel.
    HandOffThenTune(usize),
}

/// The one operation that leaves the pending Sports choice and runs the next
/// step. Returns whether the next step ran: `ReturnToVideo` runs only when
/// there is something to return to, before and after retiring the choice.
pub(crate) fn leave_pending(ui: Owner, next: Next) -> bool {
    match next {
        Next::ReturnToVideo => {
            if !untracked(|| crate::root::player::can_return(ui)) {
                return false;
            }
            abandon_unstarted(ui);
            if !untracked(|| crate::root::player::can_return(ui)) {
                return false;
            }
            crate::root::panels::present_started(ui, crate::root::panels::Started::Watch);
            true
        }
        Next::Disabled => {
            crate::guide::lists::leave_game_guide(ui);
            abandon(ui);
            true
        }
        Next::HandOffThenTune(row) => {
            hand_off_to_channel(ui);
            crate::root::live_tune::play_recent(ui, row);
            true
        }
    }
}

#[derive(Clone, Copy)]
enum PublishedChoice {
    Keep,
    HandOff,
}

fn cancel_admission(ui: Owner, published: PublishedChoice) {
    let pending = state(ui).and_then(|watch| {
        watch
            .pending
            .with_untracked(|slot| slot.as_ref().map(|p| p.id))
    });
    // Retire the staged Select first so it can resume a connecting predecessor.
    // This can publish a new choice. Only clear the one captured above.
    crate::root::sports_tune::cancel(ui);
    let Some(id) = pending else { return };
    if crate::root::live_tune::starting(ui, id) {
        if matches!(published, PublishedChoice::Keep) {
            return;
        }
    } else {
        // An ordinary waiting choice can inherit a parked session. Its
        // cancellation releases that session without applying Back's rollback.
        crate::root::live_tune::retire(ui, id);
    }
    if let Some(watch) = state(ui) {
        watch.take(id);
    }
}

/// Sports channel label for playback, tiles, and notifications.
pub(crate) fn channel_name(ui: Owner, option: &WatchOption) -> String {
    if score_privacy(ui).hides_history() {
        safe_channel_name(ui, option)
    } else {
        label_with_lock(option, option.name.clone())
    }
}

fn safe_channel_name(ui: Owner, option: &WatchOption) -> String {
    let label = crate::kit::sports_words::score_safe_channel(&option.name, || {
        crate::root::sports::store(ui)?
            .choices(&option.event, ChoiceOrder::SNAPSHOT)
            .into_iter()
            .find(|choice| &choice.option == option)
            .and_then(|choice| choice.number)
    });
    label_with_lock(option, label)
}

fn now() -> i64 {
    crate::wiring::schedule_clock::now()
}

fn game_on(ui: Owner, key: &str) -> Option<Game> {
    let watch = state(ui)?;
    let channel = channel_identity(ui, key)?;
    // Follows the guide's minute, so a game past its end lets go on time.
    crate::root::guide::focus_now(ui);
    watch.games.with(|games| {
        games
            .iter()
            .find(|game| game.option.channel == channel)
            .filter(|game| now() < game.option.airing.end().saturating_add(OVERTIME_SECONDS))
            .cloned()
    })
}

fn checking_game(ui: Owner) -> Option<(String, Game)> {
    crate::root::sports::store(ui)?;
    if let Some(game) = on_screen_game(ui) {
        return Some(game);
    }
    let key = crate::root::live_tune::ready_replay_key(ui)?;
    Some((key, replay_game(ui)?))
}

pub(crate) fn details_event(ui: Owner) -> Option<EventKey> {
    // A selected replay belongs to this archive during buffering too.
    checking_game(ui)
        .map(|(_, game)| game.event)
        .or_else(|| replay_game(ui).map(|game| game.event))
}

/// The game on the main player's channel (tracked), while Sports is on.
fn on_screen_game(ui: Owner) -> Option<(String, Game)> {
    crate::root::sports::store(ui)?;
    let key = played_live_key(ui)?;
    let game = game_on(ui, &key)?;
    Some((key, game))
}

fn sure(ui: Owner, game: &Game) -> Sure {
    if game.option.status == WatchStatus::Confirmed {
        Sure::Verified
    } else if is_confirmed(ui, &game.event, &game.option.channel) {
        Sure::Confirmed
    } else {
        Sure::Unsure
    }
}

fn event(ui: Owner, key: &EventKey) -> Option<Event> {
    crate::root::sports::store(ui).and_then(|store| store.event(key))
}

fn game_state(ui: Owner, game: &Game) -> GameState {
    let event = event(ui, &game.event);
    game_state_at(
        event.as_ref().map(|event| event.status),
        event.and_then(|event| event.interval),
        game.option.airing,
        now(),
    )
}

/// `slot` is the game's scheduled time, `airing` its listing on this channel.
fn game_state_at(
    status: Option<EventStatus>,
    slot: Option<Interval>,
    airing: Interval,
    now: i64,
) -> GameState {
    let slot = slot.unwrap_or(airing);
    let status = status.map(|status| shown_status(status, Some(slot), now));
    match status {
        Some(EventStatus::Final) => GameState::Final,
        Some(EventStatus::Live) => GameState::Live,
        Some(EventStatus::Postponed) => GameState::Postponed,
        Some(EventStatus::Canceled) => GameState::Canceled,
        _ if now < airing.start() => GameState::Upcoming,
        _ if now < slot.end().saturating_add(OVERTIME_SECONDS) => GameState::Live,
        _ => GameState::Unreported,
    }
}

/// A finished game has no listing on air, so only a replay has other channels
/// to try.
#[cfg(test)]
#[test]
fn a_replays_fallbacks_are_the_channels_that_can_replay() {
    let channel = |id: &str| Choice {
        option: WatchOption {
            event: EventKey("generated".into()),
            channel: Identity {
                source: 1,
                incarnation: "generated".into(),
                channel: id.into(),
            },
            airing: iptv_core::sports::Interval::new(0, 100).expect("generated airing"),
            revision: String::new(),
            name: id.into(),
            status: iptv_core::sports::WatchStatus::Possible,
        },
        source: "Generated".into(),
        in_schedule: true,
        start_over: true,
        plays: 0,
        number: None,
        listing: None,
    };
    let [first, second] = [channel("first"), channel("second")];
    let ranked = vec![first.clone(), second.clone()];
    let tried = |archive| fallbacks(&first.option, ranked.clone(), archive, 200);
    assert_eq!(tried(true), [first.option.clone(), second.option.clone()]);
    assert_eq!(tried(false), std::slice::from_ref(&first.option));
}

#[cfg(test)]
#[test]
fn an_unreported_game_is_live_on_screen_until_overtime_ends() {
    let airing = Interval::new(10, 20).expect("generated airing");
    let end = 20 + OVERTIME_SECONDS;
    for status in [
        None,
        Some(EventStatus::Unknown),
        Some(EventStatus::Scheduled),
    ] {
        let at = |now| game_state_at(status, None, airing, now);
        assert_eq!(at(9), GameState::Upcoming);
        assert_eq!(at(end - 1), GameState::Live);
        assert_eq!(at(end), GameState::Unreported);
    }
    // The game's own slot bounds it, not the channel's longer listing.
    let slot = Interval::new(10, 15);
    let at = game_state_at(None, slot, airing, 15 + OVERTIME_SECONDS);
    assert_eq!(at, GameState::Unreported);
}

#[cfg(test)]
#[test]
fn postponed_and_canceled_games_keep_their_status_after_the_listing_starts() {
    assert_eq!(
        game_state_at(
            Some(EventStatus::Postponed),
            None,
            Interval::new(10, 30).expect("generated airing"),
            20
        ),
        GameState::Postponed
    );
    assert_eq!(
        game_state_at(
            Some(EventStatus::Canceled),
            None,
            Interval::new(10, 30).expect("generated airing"),
            20
        ),
        GameState::Canceled
    );
}

/// The game on screen over the video, for the card, banner and play bar
/// (tracked): none for an ordinary channel.
pub(crate) fn on_screen(ui: Owner) -> Option<GameOnScreen> {
    let (key, game) = on_screen_game(ui)?;
    let back_to = crate::root::live_tune::previous_key(ui)
        .filter(|previous| *previous != key)
        .and_then(|previous| game_on(ui, &previous))
        .filter(|previous| previous.event != game.event)
        .map(|previous| label_with_lock(&previous.option, previous.title));
    let sure = sure(ui, &game);
    let can_verify = sure == Sure::Unsure && game.guide_reason.is_some();
    Some(GameOnScreen {
        sure,
        state: game_state(ui, &game),
        event: game.event,
        title: game.title,
        matchup: game.matchup,
        channel: channel_name(ui, &game.option),
        back_to,
        can_verify,
    })
}

fn replaying(ui: Owner) -> bool {
    matches!(crate::root::player::playback(ui), Playback::CatchUp { .. })
}

fn replay_game(ui: Owner) -> Option<Game> {
    let Playback::CatchUp {
        window: Some(window),
        ..
    } = crate::root::player::playback(ui)
    else {
        return None;
    };
    let current = crate::playback::player::main_session(ui)?;
    let channel = crate::root::live_tune::current_channel(ui)?;
    state(ui)?.replay.with(|replay| {
        let Replay { session, game, .. } = replay.as_ref()?;
        (*session == current
            && game.option.channel == channel
            && game.option.airing.spans(window.start, window.end))
        .then(|| game.clone())
    })
}

/// Seek admission may wait for a guide page, capacity or PIN. Transfer
/// only this replay, when that exact seek opens its replacement session.
pub(crate) fn seek_replay(ui: Owner, channel: usize, playback: Playback) {
    batch(|| {
        let binding = replay_game(ui).and_then(|_| {
            let watch = state(ui)?;
            let id = watch
                .replay
                .with_untracked(|slot| slot.as_ref().map(|r| r.choice))?;
            Some((watch, id))
        });
        super::live_tune::tune_scoped(
            ui,
            channel,
            playback,
            move || {
                ui.is_live() && binding.is_none_or(|(watch, id)| watch.session_for(id).is_some())
            },
            move |_| {
                if let Some((watch, id)) = binding
                    && let Some(session) = crate::playback::player::main_session(ui)
                {
                    watch.seek_admitted(id, session);
                }
            },
        );
    });
}

/// A retry or reauthorization can transfer only the current session.
/// replay_game still verifies the channel and exact airing.
pub(crate) fn rebind_replay(ui: Owner, previous: u64, session: u64) {
    if let Some(watch) = state(ui) {
        watch.transfer(previous, session);
    }
}

/// Score-free fallbacks for the Sports archive selected on the main player.
pub(crate) fn replay_labels(ui: Owner) -> Option<crate::kit::listing_labels::ReplayLabels> {
    let store = crate::root::sports::store(ui)?;
    let watch = state(ui)?;
    if !replaying(ui) {
        return None;
    }
    let channel = crate::root::live_tune::current_channel(ui)?;
    use crate::kit::listing_labels::{FixtureReplayStart, ReplayLabels};

    let labels = |game: &Game, fixture_replay: Option<FixtureReplay>| {
        let league = store.event(&game.event).map(|event| event.league);
        let verification_hint = (game.guide_reason.is_some() && sure(ui, game) == Sure::Unsure)
            .then(|| crate::kit::sports_words::fixture_noun(league.as_ref()));
        ReplayLabels {
            title: game.title.clone(),
            channel: channel_name(ui, &game.option),
            verification_hint,
            fixture_replay: fixture_replay.map(|replay| match replay {
                FixtureReplay::Kickoff(_) => FixtureReplayStart::Kickoff,
                FixtureReplay::ProgrammeStart => FixtureReplayStart::Programme,
            }),
            league,
        }
    };

    replay_game(ui)
        .as_ref()
        .map(|game| labels(game, game.fixture_replay))
        .or_else(|| {
            watch.pending.with(|slot| {
                let pending = slot.as_ref()?;
                let selection = &pending.selection;
                (selection.replay
                    && selection.game.option.channel == channel
                    && crate::root::live_tune::starting(ui, pending.id))
                .then(|| {
                    let game = &selection.game;
                    labels(game, game.fixture_replay.map(|replay| replay.applied(ui)))
                })
            })
        })
}

fn event_for_replay(ui: Owner, key: &EventKey) -> bool {
    event(ui, key).is_some_and(|event| {
        iptv_core::sports::leagues::ReplayProfile::for_league(&event.league.0).from_fixture_start
    })
}

/// Whether a game plays on the main player: the play bar offers Live
/// games then.
pub(crate) fn playing(ui: Owner) -> bool {
    on_screen_game(ui).is_some()
}

/// One score-privacy decision for playback, labels, announcements, and lists.
///
/// Shown means shown across live Sports playback, play bar tiles, Live games,
/// and Recently Watched. A Sports replay or Watch from kickoff keeps scores
/// hidden for that playback even while the session shows scores.
pub(crate) fn score_privacy(ui: Owner) -> iptv_presentation::sports::score_privacy::Privacy {
    let mut facts = window_facts(ui);
    // Read only when it can change the answer.
    if !replay_protected(&facts)
        && facts.session != Some(iptv_presentation::sports::Scores::Visible)
    {
        facts.sports_playback = sports_playback_active(ui);
    }
    window_privacy(&facts)
}

/// What hooks without a window answer in tests: scores visible. The decision
/// is asked here like everywhere else, with facts that hide nothing.
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn visible_privacy_for_tests() -> iptv_presentation::sports::score_privacy::Privacy {
    window_privacy(&WindowFacts {
        window: Window::Main,
        session: Some(iptv_presentation::sports::Scores::Visible),
        replay_here: false,
        replay_on_main: false,
        sports_playback: false,
    })
}

/// The one reader of a window's score-privacy facts. The replay flag the
/// window kind does not read is left false, and `sports_playback` is read by
/// the caller that needs it.
fn window_facts(ui: Owner) -> WindowFacts {
    let main = crate::root::sports::main_window(ui);
    let window = if main.is_some() {
        Window::Player
    } else if crate::root::player::surface(ui).is_some_and(|surface| surface != 0) {
        Window::Tile
    } else {
        Window::Main
    };
    WindowFacts {
        window,
        session: crate::root::sports::store(ui).map(|store| store.scores(None)),
        // A player window plays no replay of its own, but a replay playing in
        // the main window stays hidden in every window (owner, 2026-12-16).
        // Waiting on a PIN, verification or the switch delay leaves the
        // current live stream on screen; publication binds the replay.
        replay_on_main: main.is_some_and(|main| replay_game(main).is_some()),
        replay_here: window == Window::Main && replay_game(ui).is_some(),
        sports_playback: false,
    }
}

/// The game panel over playback shields a protected replay's results. The
/// hub follows the session choice too, except for the game a replay is
/// playing, which stays hidden there (`SportsStore::scores`).
pub(crate) fn game_panel_hides_results(ui: Owner) -> bool {
    !crate::root::sports::visible(ui) && replay_protects_scores(ui)
}

/// The game whose replay protects scores on the main surface, if any.
pub(super) fn protected_replay_event(ui: Owner) -> Option<EventKey> {
    if crate::root::player::surface(ui).is_some_and(|surface| surface != 0) {
        return None;
    }
    replay_game(ui).map(|game| game.event)
}

pub(super) fn replay_protects_scores(ui: Owner) -> bool {
    replay_protected(&window_facts(ui))
}

/// A replay plays in this window itself. A player window follows the main
/// window's replay for score privacy, but its own programme is not the replay.
pub(crate) fn replay_playing_here(ui: Owner) -> bool {
    crate::root::sports::main_window(ui).is_none() && replay_protects_scores(ui)
}

fn sports_playback_active(ui: Owner) -> bool {
    let Some(watch) = state(ui) else { return false };
    (0..crate::playback::player::SURFACES).any(|surface| has_publication(ui, surface))
        || (watch.pending.with(Option::is_some) && crate::root::sports::store(ui).is_some())
        || replay_game(ui).is_some()
        || (crate::root::player::playback(ui) == Playback::Live
            && crate::root::live_tune::current_channel(ui).is_some_and(|channel| {
                watch.games.with(|games| {
                    games.iter().any(|game| {
                        game.option.channel == channel
                            && now() < game.option.airing.end().saturating_add(OVERTIME_SECONDS)
                    })
                })
            }))
}

/// The channel list suppresses the game banner from publication through
/// Ready. A choice still waiting for admission does not own the screen.
pub(super) fn live_game_playing_or_starting(ui: Owner) -> bool {
    playing(ui)
        || state(ui).is_some_and(|watch| {
            watch.pending.with(|slot| {
                slot.as_ref().is_some_and(|pending| {
                    !pending.selection.replay && crate::root::live_tune::starting(ui, pending.id)
                })
            })
        })
}

/// The game playing when Back should return to the hub: one started from
/// it, or from over the video after one that was.
pub(crate) fn returns_to_hub(ui: Owner) -> Option<EventKey> {
    untracked(|| hub_game(ui))
}

/// [`returns_to_hub`], subscribing to what it reads (the Back label).
pub(crate) fn hub_game(ui: Owner) -> Option<EventKey> {
    let game = on_screen_game(ui)
        .map(|(_, game)| game)
        .or_else(|| replay_game(ui).filter(|game| game.from_hub))
        .or_else(|| {
            state(ui)?.pending.with(|slot| {
                let key = slot.as_ref()?.prior_live.as_ref()?.valid_key(ui)?;
                game_on(ui, key)
            })
        });
    game.filter(|game| game.from_hub).map(|game| game.event)
}

fn remember(ui: Owner, watch: Watch, game: Game) {
    let playing = untracked(|| played_live_key(ui).and_then(|key| channel_identity(ui, &key)));
    watch.games.update(|games| {
        games.retain(|old| old.option.channel != game.option.channel);
        games.push(game);
        while games.len() > REMEMBERED {
            let Some(at) = games
                .iter()
                .position(|game| Some(&game.option.channel) != playing.as_ref())
            else {
                break;
            };
            games.remove(at);
        }
    });
}

fn from_hub(ui: Owner, from: From) -> bool {
    match from {
        From::Hub { .. } => true,
        From::Kickoff => false,
        From::Panel if untracked(|| crate::root::chrome::mode(ui)) != ViewMode::Fullscreen => true,
        From::Player | From::Panel => {
            untracked(|| checking_game(ui)).is_some_and(|(_, game)| game.from_hub)
        }
    }
}

fn labels(
    ui: Owner,
    option: &WatchOption,
    matchup: Option<Matchup<'_>>,
) -> (String, Option<SpokenMatchup>, Option<MatchupLabels>) {
    if let Some(matchup) = matchup {
        let title = matchup_title(matchup);
        if !title.is_empty() {
            return (
                title,
                SpokenMatchup::new(matchup),
                MatchupLabels::new(matchup),
            );
        }
    }
    // Stored before the replay is registered. This fallback must be safe
    // even if the current channel label can still show scores.
    (safe_channel_name(ui, option), None, None)
}

fn matchup_labels(
    ui: Owner,
    key: &EventKey,
    option: &WatchOption,
) -> (String, Option<SpokenMatchup>, Option<MatchupLabels>) {
    let Some(store) = crate::root::sports::store(ui) else {
        return labels(ui, option, None);
    };
    let snapshot = store.snapshot();
    let event = store.event(key);
    let matchup = event.as_ref().map(|event| {
        event.matchup(
            snapshot
                .venue_roles
                .get(&event.key)
                .map_or(&[], |roles| roles.as_slice()),
        )
    });
    labels(ui, option, matchup)
}

fn row_of(choice: &SportsOption) -> Option<(usize, String)> {
    let runtime = crate::wiring::runtime_owner::runtime();
    let row = runtime.sports_option_current_row(choice)?;
    let key = runtime.schedule().channel_key(row)?;
    Some((row, key))
}

/// The highest-ranked other verified live airing of the failed fixture.
pub(crate) fn verified_alternative(ui: Owner, failed: &WatchOption) -> Option<SportsOption> {
    let store = crate::root::sports::store(ui)?;
    let event = store.event(&failed.event)?;
    if !iptv_core::sports::leagues::matchup_for(&event.league.0).verified_failover {
        return None;
    }
    store
        .choices(&failed.event, ChoiceOrder::PANEL)
        .into_iter()
        .filter(|choice| {
            let option = &choice.option;
            choice.in_schedule
                && option.channel != failed.channel
                && option.confirms_live(&failed.event, now())
        })
        .filter_map(|choice| crate::root::sports::choice_for(ui, &choice.option))
        .next()
}

/// The one path a verified game takes to play: its channel keeps the
/// game, then `sports_tune` admits it (evidence, PIN, capacity). From the
/// hub it waits the guide's switch delay, as a choice in the guide does;
/// over the video it starts at once, as a channel picked there does.
pub(crate) fn watch(
    ui: Owner,
    choice: SportsOption,
    action: SportsPlaybackAction,
    from: From,
    rejected: impl FnOnce() + 'static,
) {
    let candidates = if action == SportsPlaybackAction::StartOver
        && choice.option.status == WatchStatus::Possible
    {
        possible(ui, &choice.option, true)
    } else {
        Vec::new()
    };
    watch_choice(ui, choice, action, from, candidates, rejected);
}

fn watch_choice(
    ui: Owner,
    choice: SportsOption,
    action: SportsPlaybackAction,
    from: From,
    candidates: Vec<WatchOption>,
    rejected: impl FnOnce() + 'static,
) {
    let event = choice.option.event.clone();
    let (title, speech, matchup) = matchup_labels(ui, &event, &choice.option);
    let ask = choice.option.status == WatchStatus::Possible
        && !untracked(|| is_confirmed(ui, &event, &choice.option.channel));
    let fixture_replay =
        (action == SportsPlaybackAction::StartOver && event_for_replay(ui, &event)).then(|| {
            choice
                .kickoff()
                .map_or(FixtureReplay::ProgrammeStart, FixtureReplay::Kickoff)
        });
    let guide_reason = choice.guide_candidate_reason();
    let overlap = choice.listing_overlaps();
    let selection = Selection {
        game: Game {
            event,
            title,
            speech,
            matchup,
            option: choice.option.clone(),
            guide_reason,
            fixture_replay,
            candidates,
            from_hub: from_hub(ui, from),
        },
        ask,
        overlap,
        fullscreen: match from {
            From::Hub { fullscreen } => fullscreen.then_some(Fullscreen::WithPlayingPanel),
            _ => Some(Fullscreen::Direct),
        },
        replay: action == SportsPlaybackAction::StartOver,
    };
    crate::root::sports_tune::select(
        ui,
        choice,
        action,
        matches!(from, From::Hub { .. }),
        registration(ui, selection),
        rejected,
    );
}

fn enter_fullscreen(ui: Owner) {
    crate::root::chrome::apply(
        ui,
        crate::root::chrome::ChromeCommand::ApplyMode(crate::kit::mode::Action::EnterFullscreen),
    );
}

fn tune_listing(ui: Owner, channel: usize, playback: Playback, selection: Selection) {
    tune_registered(
        ui,
        channel,
        playback,
        LiveHistoryTiming::OnFirstReady,
        registration(ui, selection),
    );
}

/// The one path a game on a channel nobody verified takes: the channel
/// plays as any channel does (`live_tune`, with its PIN), full screen, and
/// the "Is this…?" card asks about it unless the viewer already answered
/// Yes. `candidates[at]` plays; the others are what "No, try…" tries.
/// Returns whether it started.
pub(crate) fn watch_unsure(ui: Owner, candidates: Vec<WatchOption>, at: usize, from: From) -> bool {
    let Some(option) = candidates.get(at).cloned() else {
        return false;
    };
    let Some(choice) = crate::root::sports::choice_for(ui, &option) else {
        return false;
    };
    if event(ui, &option.event).is_some_and(|event| event.status == EventStatus::Final) {
        watch_choice(
            ui,
            choice,
            SportsPlaybackAction::StartOver,
            from,
            candidates,
            || {},
        );
        return true;
    }
    let Some((row, _)) = row_of(&choice) else {
        return false;
    };
    let event = option.event.clone();
    let (title, speech, matchup) = matchup_labels(ui, &event, &option);
    let answered = untracked(|| is_confirmed(ui, &event, &option.channel));
    let guide_reason = choice.guide_candidate_reason();
    let selection = Selection {
        game: Game {
            event,
            title,
            speech,
            matchup,
            option,
            guide_reason,
            fixture_replay: None,
            candidates,
            from_hub: from_hub(ui, from),
        },
        ask: !answered,
        overlap: choice.listing_overlaps(),
        fullscreen: Some(Fullscreen::Direct),
        replay: false,
    };
    tune_listing(ui, row, Playback::Live, selection);
    true
}

/// A listing found in the guide search is always a candidate for this game.
pub(crate) fn watch_guide_listing(
    ui: Owner,
    option: WatchOption,
    channel: usize,
    archive: Option<iptv_core::guide::Program>,
) {
    let event = option.event.clone();
    let (title, speech, matchup) = matchup_labels(ui, &event, &option);
    let answered = untracked(|| is_confirmed(ui, &event, &option.channel));
    let selection = Selection {
        game: Game {
            event,
            title,
            speech,
            matchup,
            option,
            guide_reason: None,
            fixture_replay: None,
            candidates: Vec::new(),
            from_hub: false,
        },
        ask: !answered,
        overlap: false,
        fullscreen: Some(Fullscreen::Direct),
        replay: archive.is_some(),
    };
    if archive.is_none()
        && crate::root::live_tune::reuse_guide(
            ui,
            &selection.game.option.channel,
            registration(ui, selection.clone()),
        )
    {
        return;
    }
    if let Some(program) = archive {
        crate::playback::archive_playback::authorize_sports_listing(
            ui,
            channel,
            program,
            move |channel, program, window| {
                let still_listed = crate::guide::lists::game_guide_option(ui, channel, program)
                    .is_some_and(|option| option == selection.game.option);
                let airing = selection.game.option.airing;
                if still_listed
                    && window.is_some_and(|window| airing.spans(window.start, window.end))
                {
                    tune_listing(
                        ui,
                        channel,
                        Playback::CatchUp {
                            start: program.start,
                            offset: 0,
                            window,
                        },
                        selection,
                    );
                }
            },
        );
    } else {
        tune_listing(ui, channel, Playback::Live, selection);
    }
}

/// A cup listing uses ordinary Live TV admission and keeps its guide-only status.
pub(crate) fn watch_club_listing(ui: Owner, cup: iptv_runtime::sports::GuideCupAiring) {
    let runtime = crate::wiring::runtime_owner::runtime();
    if !cup.airing.contains(now()) {
        return;
    }
    let event = EventKey(format!(
        "cup:{}:{}:{}",
        cup.channel.source,
        cup.channel.channel,
        cup.airing.start()
    ));
    let option = WatchOption {
        event: event.clone(),
        channel: cup.channel,
        airing: cup.airing,
        revision: String::new(),
        name: cup.channel_name,
        status: WatchStatus::Possible,
    };
    let Some(row) = runtime.sports_guide_channel(&option, &*runtime.schedule()) else {
        return;
    };
    let selection = Selection {
        game: Game {
            event,
            title: cup.title,
            speech: None,
            matchup: None,
            option,
            guide_reason: None,
            fixture_replay: None,
            candidates: Vec::new(),
            from_hub: true,
        },
        ask: false,
        overlap: false,
        fullscreen: Some(Fullscreen::Direct),
        replay: false,
    };
    if channel_allowed(&runtime, &selection.game.option.channel)
        && crate::root::live_tune::reuse_guide(
            ui,
            &selection.game.option.channel,
            registration(ui, selection.clone()),
        )
    {
        return;
    }
    tune_registered(
        ui,
        row,
        Playback::Live,
        LiveHistoryTiming::OnStart,
        registration(ui, selection),
    );
}

/// The previous channel (Right): a game it played comes back as a game,
/// through the game's own path; anything else, or a game whose verified
/// airing is gone, plays as a channel. Returns whether it took the key.
pub(crate) fn previous(ui: Owner, key: &str) -> bool {
    if crate::root::sports::store(ui).is_none() {
        return false;
    }
    let Some(game) = untracked(|| game_on(ui, key)) else {
        return false;
    };
    if game.option.status != WatchStatus::Confirmed {
        // An unverified game plays as its channel and keeps its game; the
        // card does not come back on its own.
        let Some(row) = crate::wiring::runtime_owner::schedule().find_channel(key) else {
            return false;
        };
        let selection = Selection {
            game,
            ask: false,
            overlap: false,
            fullscreen: None,
            replay: false,
        };
        tune_listing(ui, row, Playback::Live, selection);
        return true;
    }
    let Some(choice) = crate::root::sports::choice_for(ui, &game.option)
        .filter(|choice| choice.option.confirms_live(&game.event, now()))
    else {
        return false;
    };
    watch(
        ui,
        choice,
        SportsPlaybackAction::WatchLive,
        From::Player,
        || {},
    );
    true
}

// --- The viewer's answers ---------------------------------------------

fn answer_keys(ui: Owner, event: &EventKey) -> Vec<EventKey> {
    let Some(store) = crate::root::sports::store(ui) else {
        return vec![event.clone()];
    };
    store.snapshot().links.keys_of(event)
}

/// Whether the viewer confirmed `event` on `channel` on this TV, and the
/// answer still holds (tracked: it follows [`confirm`] and [`unconfirm`]).
/// The game panel's "Confirmed by you" tag reads this.
pub(crate) fn is_confirmed(ui: Owner, event: &EventKey, channel: &Identity) -> bool {
    if let Some(watch) = state(ui) {
        watch.answers.get();
    }
    let runtime = crate::wiring::runtime_owner::runtime();
    let now = now();
    answer_keys(ui, event)
        .iter()
        .any(|key| runtime.sports_channel_confirmed(key, channel, now))
}

/// "Yes, keep watching": `event` is on `channel`, for this game only, on
/// this TV, until the game's end (`airing_end`) plus room for overtime.
/// The game panel's "Yes, … is showing this game" calls this too.
pub(crate) fn confirm(ui: Owner, event: &EventKey, channel: &Identity, airing_end: i64) {
    let until = airing_end.saturating_add(OVERTIME_SECONDS);
    if crate::wiring::runtime_owner::runtime().confirm_sports_channel(
        event.clone(),
        channel.clone(),
        until,
    ) && let Some(watch) = state(ui)
    {
        watch.answers.update(|n| *n = n.wrapping_add(1));
    }
}

/// Takes back a viewer's answer for this game and channel.
pub(crate) fn unconfirm(ui: Owner, event: &EventKey, channel: &Identity) {
    let runtime = crate::wiring::runtime_owner::runtime();
    let mut changed = false;
    for key in answer_keys(ui, event) {
        changed |= runtime.unconfirm_sports_channel(&key, channel);
    }
    if changed && let Some(watch) = state(ui) {
        watch.answers.update(|n| *n = n.wrapping_add(1));
    }
}

// --- The "Is this…?" card ---------------------------------------------

/// The card's question while it shows (tracked): over full-screen video,
/// the channel it asks about playing, not yet answered.
pub(crate) fn question(ui: Owner) -> Option<Question> {
    let watch = state(ui)?;
    let asking = watch.asking.get()?;
    // Anything opened above the video (a PIN, "Keep this picture mode?",
    // a menu) covers the card: it steps aside, keys and screen reader
    // included, and comes back when that closes.
    // Explicit player panels, the strip and channel entry can take over.
    // A tap or pointer movement cannot raise the play bar over the question.
    if crate::root::chrome::mode(ui) != ViewMode::Fullscreen
        || crate::shell::overlays::any_overlay_open(ui)
        || crate::root::multiview::is_open(ui)
        || crate::root::play_bar::strip_open(ui)
        || matches!(
            crate::root::panels::shown(ui),
            iptv_presentation::panels::Shown::Info
                | iptv_presentation::panels::Shown::Card
                | iptv_presentation::panels::Shown::Controls
        )
        || crate::root::panels::channel_number_active(ui)
    {
        return None;
    }
    let (key, game) = checking_game(ui)?;
    if game.option.channel != asking.channel || sure(ui, &game) != Sure::Unsure {
        return None;
    }
    let schedule = crate::wiring::runtime_owner::schedule();
    let listing = schedule.find_channel(&key).and_then(|row| {
        let minute = match crate::root::player::playback(ui) {
            Playback::CatchUp { start, .. } => start,
            _ => crate::root::guide::focus_now(ui),
        };
        let program = schedule.program_at(row, minute);
        match schedule.listing(row, program) {
            Some(
                iptv_core::guide::Listing::Title(title) | iptv_core::guide::Listing::Live(title),
            ) if !title.trim().is_empty() => Some(title),
            _ => None,
        }
    });
    let reason = game.guide_reason;
    let early_start =
        (reason == Some(GuideCandidateReason::StartsTooEarly)).then(|| game.option.airing.start());
    let listing = listing.filter(|_| !(reason.is_some() && replaying(ui)));
    let matchup = event(ui, &game.event);
    let overlaps = asking.overlap && game.option.airing.contains(now());
    let (explanation, listing) = question_copy(
        &game.title,
        matchup.as_ref(),
        listing,
        overlaps,
        reason.is_some(),
        score_privacy(ui),
    );
    Some(Question {
        league: crate::root::sports::store(ui)
            .and_then(|store| store.event(&game.event))
            .map(|event| event.league),
        next: next_candidate(ui, &game).map(|(_, option)| channel_name(ui, &option)),
        channel: channel_name(ui, &game.option),
        title: game.title,
        explanation,
        overlaps,
        listing,
        early_start,
        guide_candidate: reason.is_some(),
        focus: asking.focus,
    })
}

impl Question {
    pub(crate) fn button(&self, answer: Answer) -> String {
        if self.guide_candidate
            && answer == Answer::No
            && let Some(next) = &self.next
        {
            return trf("No, try {channel}", &[("channel", next.into())]);
        }
        answer_button(answer, self.next.as_deref())
    }
}

fn question_copy(
    title: &str,
    event: Option<&Event>,
    listing: Option<String>,
    overlaps: bool,
    guide_candidate: bool,
    privacy: crate::kit::listing_labels::ScorePrivacy,
) -> (Option<String>, Option<String>) {
    let listing = listing.filter(|listing| privacy.playback_title_visible(listing));
    let repeats_matchup = listing.as_deref().is_some_and(|listing| {
        let listed = iptv_search::tokens(listing);
        listed == iptv_search::tokens(title)
            || event.is_some_and(|event| {
                let [first, second] = event.participants.as_slice() else {
                    return false;
                };
                [first, second].into_iter().all(|team| {
                    let name = iptv_search::tokens(&team.name);
                    !name.is_empty() && listed.windows(name.len()).any(|words| words == name)
                })
            })
    });
    let listing = listing.filter(|_| !repeats_matchup);
    if overlaps {
        return (
            Some(tr("Two guide listings overlap on this channel.").to_owned()),
            listing,
        );
    }
    if repeats_matchup {
        return (
            Some(tr("The guide names the matchup but doesn't verify this airing.").to_owned()),
            None,
        );
    }
    let explanation = listing.map(|listing| {
        trf(
            if guide_candidate {
                "This channel's guide says only “{listing}”."
            } else {
                "The guide only says “{listing}”."
            },
            &[("listing", (&listing).into())],
        )
    });
    (explanation, None)
}

/// Whether the card shows and takes the arrows, OK and Back.
pub(crate) fn asking(ui: Owner) -> bool {
    question(ui).is_some()
}

/// The player's header badge follows the overlay's visibility.
pub(crate) fn unverified_badge(ui: Owner) -> Option<String> {
    if crate::root::chrome::mode(ui) != ViewMode::Fullscreen
        || InputOwner::covers_video(ui, |_| true)
        || crate::root::play_bar::shows(ui)
    {
        return None;
    }
    let (_, game) = checking_game(ui)?;
    (sure(ui, &game) == Sure::Unsure).then(|| {
        let unverified = tr("Not verified");
        if game.guide_reason.is_some() {
            let channel = channel_name(ui, &game.option);
            let question = trf("Is this {game}?", &[("game", (&game.title).into())]);
            format!("{channel} · {unverified} · {question}")
        } else {
            unverified.to_owned()
        }
    })
}

/// The next available candidate after the one playing.
fn next_candidate(ui: Owner, game: &Game) -> Option<(usize, WatchOption)> {
    let runtime = crate::wiring::runtime_owner::runtime();
    let at = game
        .candidates
        .iter()
        .position(|option| option == &game.option)?;
    let archive = replaying(ui);
    let guide_candidate = game.guide_reason.is_some();
    game.candidates
        .iter()
        .enumerate()
        .skip(at + 1)
        .filter(|(_, option)| {
            crate::root::sports::choice_for(ui, option).is_some_and(|choice| {
                row_of(&choice).is_some()
                    && if archive {
                        runtime.sports_can_start_over(&choice, now())
                    } else {
                        option.airing.contains(now())
                    }
            })
        })
        .filter(|(_, option)| guide_candidate || channel_allowed(&runtime, &option.channel))
        .min_by_key(|(_, option)| !channel_allowed(&runtime, &option.channel))
        .map(|(at, option)| (at, option.clone()))
}

/// A key while the card shows: Left and Right move between its buttons,
/// OK answers, Back hides it (the badge stays). Every other key does
/// nothing while it shows.
pub(crate) fn key(ui: Owner, action: iptv_nav::Action) {
    use iptv_nav::Action;
    let Some(watch) = state(ui) else { return };
    match action {
        Action::MoveLeft | Action::MoveRight | Action::MoveUp | Action::MoveDown => {
            if matches!(action, Action::MoveUp | Action::MoveDown)
                && !crate::playback::game_check::stacked(crate::kit::scale::now())
            {
                return;
            }
            let before = watch.asking.with_untracked(|a| a.as_ref().map(|a| a.focus));
            watch.asking.update(|asking| {
                if let Some(asking) = asking {
                    let at = ANSWERS.iter().position(|a| *a == asking.focus).unwrap_or(0);
                    let to = if matches!(action, Action::MoveRight | Action::MoveDown) {
                        (at + 1).min(ANSWERS.len() - 1)
                    } else {
                        at.saturating_sub(1)
                    };
                    asking.focus = ANSWERS[to];
                }
            });
            // The card's focus is its own: a screen reader hears each move.
            let after = watch.asking.with_untracked(|a| a.as_ref().map(|a| a.focus));
            if let Some(focus) = after.filter(|after| Some(*after) != before) {
                announce_for_accessibility(answer_label(ui, focus));
            }
        }
        Action::Select | Action::ShowPanels | Action::ShowControls | Action::ShowRecent => {
            if let Some(focus) = watch.asking.with_untracked(|a| a.as_ref().map(|a| a.focus)) {
                answer(ui, focus);
            }
        }
        Action::Back => hide(ui),
        _ => {}
    }
}

/// An answer's button text, as the card shows it.
pub(crate) fn answer_label(ui: Owner, answer: Answer) -> String {
    untracked(|| question(ui)).map_or_else(
        || answer_button(answer, None),
        |question| question.button(answer),
    )
}

pub(crate) fn answer_button(answer: Answer, next: Option<&str>) -> String {
    match answer {
        Answer::Later => tr("Not sure yet").to_owned(),
        Answer::Yes => tr("Yes, keep watching").to_owned(),
        Answer::No => match next {
            Some(next) => trf("Try {channel}", &[("channel", next.into())]),
            None => tr("No, it isn't").to_owned(),
        },
    }
}

/// OK reaches the verification card again after the viewer deferred the answer.
pub(crate) fn verification_shortcut(ui: Owner) -> bool {
    if crate::root::chrome::mode(ui) != ViewMode::Fullscreen
        || crate::root::play_bar::captures(ui)
        || crate::shell::overlays::any_overlay_open(ui)
    {
        return false;
    }
    let Some(watch) = state(ui) else { return false };
    let Some((_, game)) = checking_game(ui) else {
        return false;
    };
    if watch.asking.get_untracked().is_some()
        || sure(ui, &game) != Sure::Unsure
        || game.guide_reason.is_none()
    {
        return false;
    }
    match crate::root::panels::shown(ui) {
        iptv_presentation::panels::Shown::Hidden => {
            crate::root::panels::command(ui, crate::stores::panels::PanelCommand::ShowBanner);
        }
        iptv_presentation::panels::Shown::Banner => {
            crate::root::panels::command(ui, crate::stores::panels::PanelCommand::Hide);
            watch.asking.set(Some(Asking {
                channel: game.option.channel.clone(),
                overlap: crate::root::sports::choice_for(ui, &game.option)
                    .is_some_and(|choice| choice.listing_overlaps()),
                focus: Answer::Later,
                announced: false,
            }));
        }
        _ => return false,
    }
    true
}

/// The kept guide should open without the feed the viewer just rejected.
pub(crate) fn stop_rejected_candidate(ui: Owner, event: &EventKey) {
    if untracked(|| checking_game(ui)).is_some_and(|(_, game)| {
        &game.event == event && game.guide_reason.is_some() && sure(ui, &game) == Sure::Unsure
    }) {
        crate::playback::player::stop_surface(ui, 0);
    }
}

/// Hides the card; the badge stays and the card does not come back
/// on its own.
pub(crate) fn hide(ui: Owner) {
    if let Some(watch) = state(ui) {
        watch.asking.set(None);
    }
}

/// A button pressed (pointer, touch, screen reader) or OK on it.
pub(crate) fn answer(ui: Owner, answer: Answer) {
    let Some((_, game)) = untracked(|| checking_game(ui)) else {
        hide(ui);
        return;
    };
    match answer {
        Answer::Later => hide(ui),
        Answer::Yes => {
            hide(ui);
            let (event, channel) = (game.event.clone(), game.option.channel.clone());
            let end = game.option.airing.end();
            let answer_end =
                if matches!(crate::root::player::playback(ui), Playback::CatchUp { .. }) {
                    end.max(now())
                } else {
                    end
                };
            confirm(ui, &event, &channel, answer_end);
            let surface = crate::root::player::surface(ui).unwrap_or(0);
            let message = move || {
                let channel_name = channel_name(ui, &game.option);
                let fields = &[
                    ("game", (&game.title).into()),
                    ("channel", (&channel_name).into()),
                ];
                if crate::kit::scale::tv() && game.guide_reason.is_some() {
                    trf(
                        "Saved on this TV: {game} is on {channel}. Hold OK on the channel to forget it.",
                        fields,
                    )
                } else if crate::kit::scale::tv() {
                    trf(
                        "Saved on this TV: {game} is on {channel}. Undo it in Program details.",
                        fields,
                    )
                } else {
                    trf(
                        "Saved on this device: {game} is on {channel}. Undo it in Program details.",
                        fields,
                    )
                }
            };
            crate::kit::toast::notify_action_message(surface, message, tr("Undo"), move || {
                unconfirm(ui, &event, &channel)
            });
        }
        Answer::No => {
            let guide_candidate = game.guide_reason.is_some();
            if let Some((at, _)) = next_candidate(ui, &game) {
                let mut candidates = game.candidates;
                // Keep earlier untried entries when current parental access changes their rank.
                let current = candidates.iter().position(|option| option == &game.option);
                let next = candidates.remove(at);
                if let Some(current) = current {
                    candidates.drain(..=current);
                }
                candidates.insert(0, next);
                watch_unsure(ui, candidates, 0, From::Player);
            } else if guide_candidate {
                hide(ui);
                crate::root::menu::open_sports(
                    ui,
                    iptv_presentation::sports::Panel::CandidatesExhausted(game.event),
                    false,
                );
            } else {
                hide(ui);
                let surface = crate::root::player::surface(ui).unwrap_or(0);
                let event =
                    crate::root::sports::store(ui).and_then(|store| store.event(&game.event));
                crate::kit::toast::notify_action_on(
                    surface,
                    tr(
                        match fixture_noun(event.as_ref().map(|event| &event.league)) {
                            GameNoun::Game => {
                                "None of these channels is showing this game. Your provider may not carry it."
                            }
                            GameNoun::Match => {
                                "None of these channels is showing this match. Your provider may not carry it."
                            }
                        },
                    ),
                    tr("Live games"),
                    move || crate::root::play_bar::open_live_games(ui),
                );
            }
        }
    }
}

// --- The strip's live games -------------------------------------------

/// The strip's live games section (tracked): none while no game is live.
/// The viewer's teams first, then by kickoff; a game nobody verified shows
/// its first candidate channel. Games no channel of the viewer's lists
/// are only counted.
pub(crate) fn live_games(ui: Owner) -> Option<LiveGames> {
    state(ui)?.access_tick.get();
    let store = crate::root::sports::store(ui)?;
    let snapshot = store.snapshot();
    let now = now();
    let runtime = crate::wiring::runtime_owner::runtime();
    let allowed = |option: &WatchOption| channel_allowed(&runtime, &option.channel);
    let playing = on_screen_game(ui).map(|(_, game)| game);
    let mut games = Vec::new();
    let mut elsewhere = 0;
    let mut elsewhere_matches = 0;
    for event in &snapshot.events {
        let live = live_now(event.status, event.interval, now);
        if !live || event.participants.is_empty() {
            continue;
        }
        let active = playing.as_ref().filter(|game| {
            snapshot.links.game_of(&game.event) == &event.key && allowed(&game.option)
        });
        let locked = snapshot.options.iter().any(|choice| {
            choice.in_schedule
                && choice.option.event == event.key
                && choice.option.airing.contains(now)
                && !allowed(&choice.option)
        });
        let best = active
            .map(|game| (game.option.clone(), sure(ui, game)))
            .or_else(|| {
                let option = store.lineup(&event.key, now).into_iter().next()?.option;
                let sure = if option.status == WatchStatus::Confirmed {
                    Sure::Verified
                } else if is_confirmed(ui, &event.key, &option.channel) {
                    Sure::Confirmed
                } else {
                    Sure::Unsure
                };
                Some((option, sure))
            });
        let Some((option, sure)) = best else {
            if !locked {
                elsewhere += 1;
                elsewhere_matches +=
                    usize::from(GameNoun::for_league(&event.league.0) == GameNoun::Match);
            }
            continue;
        };
        let matchup = event.matchup(
            snapshot
                .venue_roles
                .get(&event.key)
                .map_or(&[], |roles| roles.as_slice()),
        );
        let mine = matchup
            .teams()
            .iter()
            .any(|team| snapshot.follows.teams.contains(&team.key));
        games.push((
            event.interval.map_or(i64::MAX, |interval| interval.start()),
            LiveGame {
                event: event.key.clone(),
                spoken_title: SpokenMatchup::new(matchup)
                    .map_or_else(|| matchup_title(matchup), |speech| speech.label()),
                matchup: MatchupLabels::new(matchup),
                title: crate::kit::sports_words::strip_matchup(matchup),
                channel: channel_name(ui, &option),
                sure,
                playing: active.is_some(),
                mine,
            },
        ));
    }
    if games.is_empty()
        && elsewhere == 0
        && playing.is_none()
        && !crate::root::sports::verified_live_listing(ui)
    {
        return None;
    }
    games.sort_by(|(a_start, a), (b_start, b)| {
        (!a.mine, *a_start, &a.event).cmp(&(!b.mine, *b_start, &b.event))
    });
    Some(LiveGames {
        games: games.into_iter().map(|(_, game)| game).collect(),
        elsewhere,
        elsewhere_noun: if elsewhere_matches == elsewhere && elsewhere > 0 {
            GameNoun::Match
        } else {
            GameNoun::Game
        },
    })
}

fn channel_allowed(runtime: &Runtime, channel: &Identity) -> bool {
    runtime.parental_allowed(&Target::live(channel.source, &channel.channel))
}

/// The channels that may be showing `event` now: what "No, try…" tries.
fn possible(ui: Owner, selected: &WatchOption, archive: bool) -> Vec<WatchOption> {
    let Some(store) = crate::root::sports::store(ui) else {
        return vec![selected.clone()];
    };
    let ranked = store.choices(&selected.event, ChoiceOrder::PANEL);
    fallbacks(selected, ranked, archive, now())
}

/// `selected`, then one airing of each other channel worth trying, in the
/// panel's order: from the archive for a replay, on air otherwise.
fn fallbacks(
    selected: &WatchOption,
    ranked: Vec<Choice>,
    archive: bool,
    now: i64,
) -> Vec<WatchOption> {
    let want = if archive { Try::Replay } else { Try::Now };
    let mut seen = vec![selected.channel.clone()];
    std::iter::once(selected.clone())
        .chain(
            ranked
                .into_iter()
                .filter(|choice| {
                    candidate(
                        &choice.option,
                        choice.in_schedule,
                        choice.start_over,
                        now,
                        want,
                    )
                })
                .filter_map(|choice| {
                    let option = choice.option;
                    if seen.contains(&option.channel) {
                        return None;
                    }
                    seen.push(option.channel.clone());
                    Some(option)
                }),
        )
        .collect()
}

pub(crate) fn watch_possible(ui: Owner, option: WatchOption, from: From) -> bool {
    watch_unsure(ui, possible(ui, &option, false), 0, from)
}

/// A live games tile picked: the game playing shows its banner; another
/// plays through its path, full screen.
pub(crate) fn pick(ui: Owner, event: &EventKey) {
    let Some(store) = crate::root::sports::store(ui) else {
        return;
    };
    if untracked(|| {
        let snapshot = store.snapshot();
        on_screen_game(ui).is_some_and(|(_, game)| {
            snapshot.links.game_of(&game.event) == snapshot.links.game_of(event)
        })
    }) {
        crate::root::panels::show_playing(ui);
        return;
    }
    let now = now();
    let lineup: Vec<WatchOption> = untracked(|| store.lineup(event, now))
        .into_iter()
        .map(|choice| choice.option)
        .collect();
    if let Some(option) = lineup
        .first()
        .filter(|option| option.confirms_live(event, now))
        && let Some(choice) = crate::root::sports::choice_for(ui, option)
    {
        watch(
            ui,
            choice,
            SportsPlaybackAction::WatchLive,
            From::Player,
            || {},
        );
        return;
    }
    // The order the tile named one from: the viewer's confirmed lead it.
    let candidates: Vec<WatchOption> = lineup
        .into_iter()
        .filter(|option| option.status == WatchStatus::Possible)
        .collect();
    watch_unsure(ui, candidates, 0, From::Player);
}

/// The kickoff notice's Watch: the game through its one path, full
/// screen. The admission rechecks its evidence, PIN and capacity.
pub(crate) fn kickoff(ui: Owner, choice: SportsOption, event: Event, roles: [VenueRole; 2]) {
    let (title, speech, matchup) = labels(ui, &choice.option, Some(event.matchup(&roles)));
    let selection = Selection {
        game: Game {
            event: event.key,
            title,
            speech,
            matchup,
            option: choice.option.clone(),
            guide_reason: None,
            fixture_replay: None,
            candidates: Vec::new(),
            from_hub: from_hub(ui, From::Kickoff),
        },
        ask: false,
        overlap: false,
        fullscreen: Some(Fullscreen::Direct),
        replay: false,
    };
    crate::root::sports_tune::select(
        ui,
        choice,
        SportsPlaybackAction::WatchLive,
        false,
        registration(ui, selection),
        || {},
    );
}

/// The Sports hub tile: Back to the hub, the video in its preview.
pub(crate) fn open_hub(ui: Owner) {
    if !crate::root::sports::restore_preview(ui) {
        crate::root::sports::open(ui);
        if let Some((_, game)) = untracked(|| on_screen_game(ui))
            && let Some(store) = crate::root::sports::store(ui)
        {
            store.focus_event(None, &game.event);
        }
    }
}

#[cfg(test)]
mod tune_orders_tests;

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use super::*;
    use crate::root::live_tune::LiveTuneEpoch;
    use crate::stores::fakes::playback_controllers_tests::{
        FixtureStores,
        seeded::{SeedOptions, run_seeded_async},
    };
    use crate::stores::player::PlayerCommand;
    use crate::stores::shared::SharedCommand;

    /// The game over video is as sure as the guide's proof first, then the
    /// viewer's answer: the game panel's tag names them the other way round
    /// (`stores::sports::channel_row_tests`).
    #[test]
    fn the_guides_proof_is_named_before_the_viewers_answer() {
        run_seeded_async(SeedOptions::default(), |env| {
            Box::pin(async move {
                let fx = FixtureStores::new(Rc::clone(&env.runtime));
                let ui = fx.owner;
                ui.run(|| {
                    LiveTuneEpoch::new(0).provide();
                    provide(ui);
                });
                let channel =
                    iptv_guide::combined::live_identity(&*env.runtime.schedule(), 0).unwrap();
                let mut game = sample_game("generated-answer", channel, false);
                confirm(
                    ui,
                    &game.event,
                    &game.option.channel,
                    game.option.airing.end(),
                );
                assert!(is_confirmed(ui, &game.event, &game.option.channel));
                assert!(sure(ui, &game) == Sure::Verified);
                game.option.status = iptv_core::sports::WatchStatus::Possible;
                assert!(sure(ui, &game) == Sure::Confirmed);
                unconfirm(ui, &game.event, &game.option.channel);
                assert!(sure(ui, &game) == Sure::Unsure);
                fx.dispose();
            })
        });
    }

    fn sample_game(event_id: &str, channel: Identity, from_hub: bool) -> Game {
        let t = now();
        let event = EventKey(event_id.into());
        let option = WatchOption {
            event: event.clone(),
            channel,
            name: "Channel".into(),
            status: iptv_core::sports::WatchStatus::Confirmed,
            airing: iptv_core::sports::Interval::new(t - 600, t + 3_600).expect("valid interval"),
            revision: "rev-1".into(),
        };
        Game {
            event,
            title: "Team A vs Team B".into(),
            speech: None,
            matchup: None,
            option,
            guide_reason: None,
            fixture_replay: None,
            candidates: Vec::new(),
            from_hub,
        }
    }

    /// A viewer's answer saved on one listing of a merged game is found, and
    /// taken back, from every listing of that game, and never touches another
    /// game. Runs through `answer_keys` with a published snapshot; the state is
    /// settled before each read (the store is published inside the window and
    /// the runtime answers are synchronous in-memory calls: no clock, wait or
    /// shared state; docs/test-stability.md categories 1, 4 and 5 handled by
    /// building the store before the first read).
    #[test]
    fn a_viewers_answer_follows_a_merged_game_across_its_listings() {
        use crate::stores::sports::{Hooks, Snapshot, SportsStore};
        run_seeded_async(SeedOptions::default(), |env| {
            Box::pin(async move {
                let fx = FixtureStores::new(Rc::clone(&env.runtime));
                let ui = fx.owner;
                let channel =
                    iptv_guide::combined::live_identity(&*env.runtime.schedule(), 0).unwrap();
                let canonical = EventKey("generated-game-canonical".into());
                let alias = EventKey("generated-game-alias".into());
                let other = EventKey("generated-game-other".into());
                ui.run(|| {
                    provide(ui);
                    let t = iptv_core::sports::Interval::new(now() - 600, now() + 3_600)
                        .expect("valid interval");
                    let store = SportsStore::new(
                        Hooks::default(),
                        crate::stores::surfaces::SurfacesStore::new(),
                        now(),
                        t,
                        t,
                    );
                    crate::root::sports::provide_test_hub(store);
                    store.publish(Some(Snapshot {
                        links: iptv_core::sports::identity::EventLinks::default()
                            .with_projection([(alias.clone(), canonical.clone())].into()),
                        ..Snapshot::default()
                    }));
                });
                let until = now() + 3_600;
                // Saved on the alias listing, read from the game and back.
                confirm(ui, &alias, &channel, until);
                confirm(ui, &other, &channel, until);
                for asked in [&alias, &canonical] {
                    assert!(is_confirmed(ui, asked, &channel), "asked as {asked:?}");
                }
                unconfirm(ui, &canonical, &channel);
                assert!(
                    !is_confirmed(ui, &alias, &channel),
                    "the alias answer is taken back"
                );
                assert!(!is_confirmed(ui, &canonical, &channel));
                assert!(
                    is_confirmed(ui, &other, &channel),
                    "another game is untouched"
                );
                fx.dispose();
            })
        });
    }

    #[test]
    fn pending_replay_does_not_hide_the_live_channel_before_admission() {
        use crate::stores::sports::{Hooks, SportsControl, SportsStore};
        run_seeded_async(SeedOptions::default(), |env| {
            Box::pin(async move {
                let fx = FixtureStores::new(Rc::clone(&env.runtime));
                let ui = fx.owner;
                let channel =
                    iptv_guide::combined::live_identity(&*env.runtime.schedule(), 0).unwrap();
                let mut game = sample_game("generated-replay", channel, true);
                game.option.name = "Local B 2:1".into();
                let option = game.option.clone();
                let epoch = ui.run(|| {
                    let epoch = LiveTuneEpoch::new(0);
                    epoch.provide();
                    provide(ui);
                    let t = option.airing;
                    let store = SportsStore::new(
                        Hooks::default(),
                        crate::stores::surfaces::SurfacesStore::new(),
                        now(),
                        t,
                        t,
                    );
                    crate::root::sports::provide_test_hub(store);
                    store.control(SportsControl::Scores);
                    epoch
                });
                fx.player_store.command(PlayerCommand::SetPlaying(Some(0)));
                let watch = state(ui).unwrap();
                assert_eq!(channel_name(ui, &option), "Local B 2:1");
                watch.pending.set(Some(Pending {
                    id: epoch.begin(LiveHistoryTiming::OnFirstReady).unwrap().id,
                    selection: Selection {
                        game,
                        ask: false,
                        overlap: false,
                        fullscreen: Some(Fullscreen::Direct),
                        replay: true,
                    },
                    prior_live: None,
                }));
                assert_eq!(channel_name(ui, &option), "Local B 2:1");
                watch.pending.set(None);
                assert_eq!(channel_name(ui, &option), "Local B 2:1");
                fx.dispose();
            })
        });
    }

    #[test]
    fn a_choice_waiting_to_start_protects_playback_labels_when_the_session_hides_scores() {
        use crate::stores::sports::{Hooks, SportsControl, SportsStore};
        use iptv_presentation::sports::Scores;
        run_seeded_async(SeedOptions::default(), |env| {
            Box::pin(async move {
                let fx = FixtureStores::new(Rc::clone(&env.runtime));
                let ui = fx.owner;
                let channel =
                    iptv_guide::combined::live_identity(&*env.runtime.schedule(), 0).unwrap();
                let game = sample_game("generated-live", channel, true);
                let option = game.option.clone();
                let (epoch, store) = ui.run(|| {
                    let epoch = LiveTuneEpoch::new(0);
                    epoch.provide();
                    provide(ui);
                    let t = option.airing;
                    let store = SportsStore::new(
                        Hooks::default(),
                        crate::stores::surfaces::SurfacesStore::new(),
                        now(),
                        t,
                        t,
                    );
                    crate::root::sports::provide_test_hub(store);
                    (epoch, store)
                });
                // Only the session choice differs between the two halves.
                if store.scores(None) == Scores::Visible {
                    store.control(SportsControl::Scores);
                }
                assert_eq!(store.scores(None), Scores::Hidden);
                let watch = state(ui).unwrap();
                let idle = score_privacy(ui);
                assert!(idle.hides_history(), "hidden scores hide history");
                assert!(
                    !idle.hides_playback(),
                    "with no Sports playback, playback labels are not protected"
                );
                watch.pending.set(Some(Pending {
                    id: epoch.begin(LiveHistoryTiming::OnFirstReady).unwrap().id,
                    selection: Selection {
                        game,
                        ask: false,
                        overlap: false,
                        fullscreen: Some(Fullscreen::Direct),
                        replay: false,
                    },
                    prior_live: None,
                }));
                assert!(
                    score_privacy(ui).hides_playback(),
                    "a Sports choice waiting to start is Sports playback"
                );
                watch.pending.set(None);
                assert!(!score_privacy(ui).hides_playback());
                fx.dispose();
            })
        });
    }

    #[test]
    fn delayed_seek_follows_a_reauthorized_replay_but_never_its_replacement() {
        run_seeded_async(SeedOptions::default(), |env| {
            Box::pin(async move {
                let fx = FixtureStores::new(Rc::clone(&env.runtime));
                let ui = fx.owner;
                let epoch = ui.run(|| {
                    let epoch = LiveTuneEpoch::new(0);
                    epoch.provide();
                    provide(ui);
                    epoch
                });
                let channel =
                    iptv_guide::combined::live_identity(&*env.runtime.schedule(), 0).unwrap();
                let game = sample_game("generated-replay", channel, true);
                let watch = state(ui).unwrap();
                let choice = epoch.begin(LiveHistoryTiming::OnFirstReady).unwrap().id;
                watch.replay.set(Some(Replay {
                    choice,
                    session: 10,
                    game: game.clone(),
                }));
                rebind_replay(ui, 10, 11);
                rebind_replay(ui, 10, 12);
                assert_eq!(watch.session_for(choice), Some(11));
                watch.seek_admitted(choice, 13);
                assert_eq!(watch.session_for(choice), Some(13));

                // A different choice of the same game and airing cannot
                // receive an older admission or authorization callback.
                let replacement = epoch.begin(LiveHistoryTiming::OnFirstReady).unwrap().id;
                watch.replay.set(Some(Replay {
                    choice: replacement,
                    session: 14,
                    game,
                }));
                watch.seek_admitted(choice, 15);
                rebind_replay(ui, 13, 16);
                assert_eq!(watch.session_for(choice), None);
                assert_eq!(watch.session_for(replacement), Some(14));
            })
        });
    }

    #[test]
    fn a_player_window_hides_scores_while_the_main_window_plays_a_replay() {
        run_seeded_async(SeedOptions::default(), |env| {
            Box::pin(async move {
                let fx = FixtureStores::new(Rc::clone(&env.runtime));
                let main = fx.owner;
                crate::root::shared::apply(
                    main,
                    SharedCommand::SetLibraryShown(Some(env.source_id)),
                );
                main.run(|| {
                    LiveTuneEpoch::new(0).provide();
                    provide(main);
                });
                let schedule = env.runtime.schedule();
                let key = schedule.channel_key(0).expect("seeded channel 0 key");
                let identity = iptv_guide::combined::live_identity(&*schedule, 0)
                    .expect("seeded channel 0 identity");
                drop(schedule);
                // A player window is a sibling root with no Sports watch of its own.
                let (window, ()) = nsh_core::element::create_root(|| {
                    crate::root::sports::follow_main_window(Owner::current(), main);
                });
                assert!(state(window).is_none());
                assert!(!score_privacy(window).hides_playback());

                let game = sample_game("game-replay", identity, false);
                let archive = iptv_guide::playback::Archive {
                    start: game.option.airing.start(),
                    end: game.option.airing.end(),
                };
                fx.player_store.command(PlayerCommand::SetPlaying(Some(0)));
                fx.player.main().key.set(Some(key.clone()));
                fx.player.main().health.update(|h| {
                    h.start(true, 500);
                    h.resolved(501);
                    h.on_state(iptv_core::playback::PlayerState::Ready, 502);
                });
                fx.player_store
                    .command(PlayerCommand::SetPlayback(Playback::CatchUp {
                        start: 0,
                        offset: 0,
                        window: Some(archive),
                    }));
                let session = crate::playback::player::main_session(main).expect("main session");
                let choice = LiveTuneEpoch::new(0)
                    .begin(LiveHistoryTiming::OnFirstReady)
                    .unwrap()
                    .id;
                state(main).expect("main watch").replay.set(Some(Replay {
                    choice,
                    session,
                    game,
                }));

                // The replay is the main window's, and the window asks it.
                assert!(score_privacy(main).hides_playback());
                assert!(
                    score_privacy(window).hides_playback(),
                    "a replay stays hidden in every window"
                );
                assert!(replay_playing_here(main));
                assert!(
                    !replay_playing_here(window),
                    "a player window's own programme is not the replay"
                );

                state(main).expect("main watch").replay.set(None);
                assert!(!score_privacy(window).hides_playback());
                window.dispose();
            })
        });
    }

    #[test]
    fn prior_live_rejects_stale_identity_after_playlist_replacement_in_returns_to_hub_and_cancel() {
        run_seeded_async(SeedOptions::default(), |env| {
            Box::pin(async move {
                let fx = FixtureStores::new(Rc::clone(&env.runtime));
                let ui = fx.owner;
                crate::root::shared::apply(ui, SharedCommand::SetLibraryShown(Some(env.source_id)));
                let epoch = ui.run(|| {
                    let epoch = LiveTuneEpoch::new(0);
                    epoch.provide();
                    provide(ui);
                    epoch
                });

                let schedule = env.runtime.schedule();
                let ch0_key = schedule.channel_key(0).expect("seeded channel 0 key");
                let ch0_id = iptv_guide::combined::live_identity(&*schedule, 0)
                    .expect("seeded channel 0 identity");
                drop(schedule);

                let watch = state(ui).expect("sports watch state");
                let hub_game = sample_game("game-hub", ch0_id.clone(), true);
                remember(ui, watch, hub_game.clone());

                // Pending switch capturing ch0 as prior_live.
                let req = epoch
                    .begin(iptv_presentation::playback::LiveHistoryTiming::OnFirstReady)
                    .expect("tune request");
                let selection = Selection {
                    game: sample_game("game-next", ch0_id.clone(), true),
                    ask: true,
                    overlap: false,
                    fullscreen: Some(Fullscreen::Direct),
                    replay: false,
                };
                // Direct PriorLive::capture negative paths: no channel, unplayed live, replay.
                assert_eq!(PriorLive::capture(ui), None);
                fx.player_store.command(PlayerCommand::SetPlaying(Some(0)));
                fx.player_store
                    .command(PlayerCommand::SetPlayback(Playback::Live));
                fx.player.main().key.set(Some(ch0_key.clone()));
                fx.player.main().health.update(|h| {
                    h.start(true, 500);
                });
                assert_eq!(
                    PriorLive::capture(ui),
                    None,
                    "unplayed live channel must not be captured as PriorLive"
                );
                fx.player.main().health.update(|h| {
                    h.resolved(501);
                    h.on_state(iptv_core::playback::PlayerState::Ready, 502);
                });
                assert_eq!(
                    PriorLive::capture(ui),
                    Some(PriorLive::from_parts(ch0_key.clone(), ch0_id.clone()))
                );
                fx.player_store
                    .command(PlayerCommand::SetPlayback(Playback::CatchUp {
                        start: 0,
                        offset: 0,
                        window: None,
                    }));
                assert_eq!(
                    PriorLive::capture(ui),
                    None,
                    "replay playback must not be captured as PriorLive"
                );
                fx.player_store.command(PlayerCommand::SetPlaying(None));
                fx.player_store
                    .command(PlayerCommand::SetPlayback(Playback::Live));

                let valid_prior = PriorLive::from_parts(ch0_key.clone(), ch0_id.clone());
                assert_eq!(valid_prior.valid_key(ui), Some(ch0_key.as_str()));
                watch.pending.set(Some(Pending {
                    id: req.id,
                    selection: selection.clone(),
                    prior_live: Some(valid_prior),
                }));

                // Valid identity: returns_to_hub resolves the remembered hub game.
                assert_eq!(returns_to_hub(ui), Some(hub_game.event.clone()));

                // Simulate playlist replacement: same key now maps to a different Identity.
                let stale_id = Identity {
                    source: ch0_id.source + 999,
                    incarnation: ch0_id.incarnation,
                    channel: ch0_id.channel.clone(),
                };
                let stale_prior = PriorLive::from_parts(ch0_key, stale_id);
                assert_eq!(stale_prior.valid_key(ui), None);
                watch.pending.set(Some(Pending {
                    id: req.id,
                    selection,
                    prior_live: Some(stale_prior.clone()),
                }));
                assert_eq!(
                    returns_to_hub(ui),
                    None,
                    "stale prior_live identity must not steer returns_to_hub"
                );

                // Start a real selection on surface 0 (channel 1, before Ready) so `displaced`
                // is true when `live_tune::cancel` runs, then cancel with stale prior_live:
                // must NOT tune back to ch0; instead stops surface 0.
                let started_id = std::cell::Cell::new(None);
                crate::root::live_tune::tune_registered(
                    ui,
                    1,
                    Playback::Live,
                    iptv_presentation::playback::LiveHistoryTiming::OnFirstReady,
                    |id| started_id.set(Some(id)),
                );
                let id_1 = started_id.get().expect("registered tune id for channel 1");
                assert_eq!(fx.starting(), Some(id_1));
                crate::root::live_tune::cancel(ui, id_1, Some(stale_prior));
                assert_eq!(
                    crate::root::player::playing_untracked(ui),
                    None,
                    "stale prior_live identity must stop surface 0 instead of restoring replaced channel 0"
                );

                fx.dispose();
            })
        });
    }

    #[test]
    fn row45_watch_channel_now_before_ready_checks_prior_live_on_returns_to_hub() {
        run_seeded_async(SeedOptions::default(), |env| {
            Box::pin(async move {
                let fx = FixtureStores::new(Rc::clone(&env.runtime));
                let ui = fx.owner;
                crate::root::shared::apply(ui, SharedCommand::SetLibraryShown(Some(env.source_id)));
                let epoch = ui.run(|| {
                    let epoch = LiveTuneEpoch::new(0);
                    epoch.provide();
                    crate::root::sports_tune::provide(ui);
                    provide(ui);
                    epoch
                });

                let schedule = env.runtime.schedule();
                let ch0_key = schedule.channel_key(0).expect("seeded channel 0 key");
                let ch0_id = iptv_guide::combined::live_identity(&*schedule, 0)
                    .expect("seeded channel 0 identity");
                let ch1_id = iptv_guide::combined::live_identity(&*schedule, 1)
                    .expect("seeded channel 1 identity");
                drop(schedule);

                let watch = state(ui).expect("sports watch state");
                let hub_game = sample_game("game-hub-a", ch0_id.clone(), true);
                remember(ui, watch, hub_game.clone());

                // 1. Channel 0 is playing live (Ready / played) from the hub, then viewer starts
                // an unverified game B on channel 1 from the hub (before Ready on channel 1).
                fx.player_store.command(PlayerCommand::SetPlaying(Some(0)));
                fx.player_store
                    .command(PlayerCommand::SetPlayback(Playback::Live));
                fx.player.main().key.set(Some(ch0_key.clone()));
                fx.player.main().health.update(|h| {
                    h.start(true, 1_000);
                    h.resolved(1_001);
                    h.on_state(iptv_core::playback::PlayerState::Ready, 1_002);
                });

                // hand_off_to_channel must preserve an in-flight Reopen::Reauthorize.
                assert!(env.runtime.reserve_viewing(0, env.source_id));
                let reopen_rev = env
                    .runtime
                    .viewing_reservation_revision(0)
                    .expect("reopen reservation");
                assert!(crate::root::sports_tune::install_test_pending_reopen(
                    ui,
                    &epoch,
                    reopen_rev,
                    crate::playback::player::main_session(ui).expect("ready hub session"),
                ));
                hand_off_to_channel(ui);
                assert_eq!(
                    env.runtime.viewing_reservation_revision(0),
                    Some(reopen_rev),
                    "hand_off_to_channel must preserve an in-flight foreground Reopen::Reauthorize"
                );
                assert!(env.runtime.release_viewing_revision(0, reopen_rev));

                // A staged reservation has displaced the ready stream. An ordinary
                // unverified choice inherits the parked session, then gets cancelled
                // while still waiting for admission.
                let ready = crate::playback::player::main_session(ui).expect("ready");
                assert!(env.runtime.reserve_viewing(0, env.source_id));
                let revision = env.runtime.viewing_reservation_revision(0).unwrap();
                crate::root::sports_tune::install_test_pending_select(ui, &epoch, revision, ready)
                    .expect("staged select");
                crate::root::sports_tune::supersede(ui);
                let ordinary = epoch
                    .begin(iptv_presentation::playback::LiveHistoryTiming::OnFirstReady)
                    .expect("unpublished ordinary selection");
                registration(
                    ui,
                    Selection {
                        game: sample_game("waiting", ch1_id.clone(), true),
                        ask: true,
                        overlap: false,
                        fullscreen: None,
                        replay: false,
                    },
                )(ordinary.id);
                assert!(epoch.has_deferred_reauthorization());
                abandon(ui);
                assert!(
                    !epoch.has_deferred_reauthorization(),
                    "ordinary cancellation must resume the parked stream"
                );
                let restored = crate::playback::player::main_session(ui);
                assert_ne!(restored, Some(ready));
                assert!(watch.pending.with_untracked(|slot| slot.is_none()));
                assert!(!epoch.continues(ordinary.id));
                abandon(ui);
                assert_eq!(crate::playback::player::main_session(ui), restored);
                assert_eq!(crate::root::player::playing_untracked(ui), Some(0));
                fx.player.main().health.update(|h| {
                    h.resolved(1_010);
                    h.on_state(iptv_core::playback::PlayerState::Ready, 1_011);
                });

                // Register unverified game B through tune_registered so channel 1 is genuinely
                // published on surface 0 with fx.starting() == Some(id) before Ready.
                let sel_b = Selection {
                    game: sample_game("game-unverified-b", ch1_id, true),
                    ask: true,
                    overlap: false,
                    fullscreen: Some(Fullscreen::Direct),
                    replay: false,
                };
                let reg_b = registration(ui, sel_b);
                let mut captured_id = None;
                tune_registered(
                    ui,
                    1,
                    Playback::Live,
                    iptv_presentation::playback::LiveHistoryTiming::OnFirstReady,
                    |id| {
                        captured_id = Some(id);
                        reg_b(id);
                    },
                );
                let id_b = captured_id.expect("registered tune id for unverified game B");
                assert_eq!(fx.starting(), Some(id_b));
                assert_eq!(
                    watch
                        .pending
                        .with_untracked(|slot| slot.as_ref().and_then(|p| p.prior_live.clone())),
                    Some(PriorLive::from_parts(ch0_key, ch0_id)),
                    "precondition: unverified game B must capture ch0 as prior_live"
                );
                assert_eq!(crate::root::player::playing_untracked(ui), Some(1));

                // 2. Before Ready, viewer opens game details / promotes preview (cancel_play /
                // fullscreen -> abandon_unstarted), which must preserve the published starting
                // selection on channel 1.
                abandon_unstarted(ui);
                assert_eq!(fx.starting(), Some(id_b));
                assert_eq!(crate::root::player::playing_untracked(ui), Some(1));

                // 3. Before Ready, viewer chooses "watch this channel now" (root/sports.rs):
                // `leave_pending(ui, Next::HandOffThenTune(1))` = `hand_off_to_channel(ui)` + `play_recent(ui, 1)`.
                // Must clear `watch.pending` without restoring channel 0 or restarting channel 1.
                let session_before = crate::playback::player::main_session(ui);
                hand_off_to_channel(ui);
                crate::root::live_tune::play_recent(ui, 1);

                // 4. Leftover `prior_live` on `watch.pending` must be cleared so it does not
                // steer `returns_to_hub`, and channel 1 must keep its existing session without
                // ever tuning back to channel 0.
                assert!(
                    watch.pending.with_untracked(|slot| slot.is_none()),
                    "sports_watch::hand_off_to_channel must clear watch.pending"
                );
                assert_eq!(crate::root::player::playing_untracked(ui), Some(1));
                assert_eq!(
                    crate::playback::player::main_session(ui),
                    session_before,
                    "hand_off_to_channel must not restore channel 0 or restart channel 1"
                );
                assert_eq!(
                    returns_to_hub(ui),
                    None,
                    "row 45 fix: sports_watch::hand_off_to_channel clears watch.pending.prior_live before play_recent"
                );

                assert_eq!(fx.starting(), Some(id_b));
                // 5. With watch.pending == None, sports_watch::abandon must still retire a
                // pending verified sports_tune Select choice (clearing its viewing reservation).
                assert!(env.runtime.reserve_viewing(0, env.source_id));
                let rev = env
                    .runtime
                    .viewing_reservation_revision(0)
                    .expect("verified reservation");
                assert!(
                    crate::root::sports_tune::install_test_pending_select(
                        ui,
                        &epoch,
                        rev,
                        crate::playback::player::main_session(ui).unwrap_or(1),
                    )
                    .is_some()
                );
                abandon(ui);
                assert_eq!(
                    env.runtime.viewing_reservation_revision(0),
                    None,
                    "sports_watch::abandon must retire pending verified sports_tune work when watch.pending is None"
                );

                fx.dispose();
            })
        });
    }

    #[test]
    fn row45_abandon_unstarted_resumes_parked_session_for_unpublished_verified_choice() {
        run_seeded_async(SeedOptions::default(), |env| {
            Box::pin(async move {
                let fx = FixtureStores::new(Rc::clone(&env.runtime));
                let ui = fx.owner;
                crate::root::shared::apply(ui, SharedCommand::SetLibraryShown(Some(env.source_id)));
                let epoch = ui.run(|| {
                    let epoch = LiveTuneEpoch::new(0);
                    epoch.provide();
                    crate::root::sports_tune::provide(ui);
                    provide(ui);
                    epoch
                });

                let schedule = env.runtime.schedule();
                let ch0_key = schedule.channel_key(0).expect("seeded channel 0 key");
                let ch0_id = iptv_guide::combined::live_identity(&*schedule, 0)
                    .expect("seeded channel 0 identity");
                let ch1_id = iptv_guide::combined::live_identity(&*schedule, 1)
                    .expect("seeded channel 1 identity");
                drop(schedule);

                let watch = state(ui).expect("sports watch state");
                let hub_game = sample_game("game-hub-abandon", ch0_id.clone(), true);
                let choice_game = sample_game("game-verified-choice", ch1_id, true);

                // 1. Connecting on-screen session on channel 0 that has NOT reached Ready yet
                // (`PriorLive::capture(ui)` is None).
                tune_registered(
                    ui,
                    0,
                    Playback::Live,
                    iptv_presentation::playback::LiveHistoryTiming::OnFirstReady,
                    |_| {},
                );
                let connecting_session =
                    crate::playback::player::main_session(ui).expect("connecting session");
                assert!(
                    PriorLive::capture(ui).is_none(),
                    "unready connecting session must not produce PriorLive"
                );

                // A superseding ordinary choice inherits the staged reservation's
                // parked predecessor even if that predecessor never reached Ready.
                assert!(env.runtime.reserve_viewing(0, env.source_id));
                let revision = env.runtime.viewing_reservation_revision(0).unwrap();
                crate::root::sports_tune::install_test_pending_select(
                    ui,
                    &epoch,
                    revision,
                    connecting_session,
                )
                .expect("staged selection");
                crate::root::sports_tune::supersede(ui);
                let ordinary = epoch
                    .begin(iptv_presentation::playback::LiveHistoryTiming::OnFirstReady)
                    .expect("waiting ordinary selection");
                registration(
                    ui,
                    Selection {
                        game: choice_game.clone(),
                        ask: true,
                        overlap: false,
                        fullscreen: None,
                        replay: false,
                    },
                )(ordinary.id);
                assert!(epoch.has_deferred_reauthorization());
                assert!(fx.abandoned(connecting_session));
                abandon_unstarted(ui);
                assert_eq!(
                    crate::root::player::playing_untracked(ui),
                    Some(0),
                    "ordinary cancellation lost the connecting predecessor"
                );
                let resumed =
                    crate::playback::player::main_session(ui).expect("resumed predecessor");
                assert_ne!(resumed, connecting_session);
                assert!(!epoch.has_deferred_reauthorization());
                assert!(watch.pending.with_untracked(|slot| slot.is_none()));
                assert!(untracked(|| crate::root::player::can_return(ui)));

                tune_registered(
                    ui,
                    0,
                    Playback::Live,
                    iptv_presentation::playback::LiveHistoryTiming::OnFirstReady,
                    |_| {},
                );
                let connecting_session =
                    crate::playback::player::main_session(ui).expect("new connecting session");

                // 2. Verified Sports choice staged in `sports_tune` shares its TuneId with
                // `watch.pending`; `epoch.begin` marks `connecting_session` as Superseded.
                assert!(env.runtime.reserve_viewing(0, env.source_id));
                let rev = env
                    .runtime
                    .viewing_reservation_revision(0)
                    .expect("staged reservation");
                let verified_id = crate::root::sports_tune::install_test_pending_select(
                    ui,
                    &epoch,
                    rev,
                    connecting_session,
                )
                .expect("pending verified select");
                assert!(
                    fx.abandoned(connecting_session),
                    "request_selection marks connecting session Superseded"
                );
                watch.pending.set(Some(Pending {
                    id: verified_id,
                    selection: Selection {
                        game: choice_game.clone(),
                        ask: false,
                        overlap: false,
                        fullscreen: None,
                        replay: false,
                    },
                    prior_live: None,
                }));

                // 3. `abandon_unstarted` (used by `cancel_play` and `fullscreen`) must retire
                // the verified Select with restore=true, resume the parked connecting session
                // without stopping surface 0, and clear `watch.pending`.
                abandon_unstarted(ui);
                assert_eq!(
                    env.runtime.viewing_reservation_revision(0),
                    None,
                    "abandon_unstarted must release the staged viewing reservation"
                );
                assert!(
                    !epoch.has_deferred_reauthorization(),
                    "abandon_unstarted must resume the parked session instead of leaving it deferred"
                );
                let restored_session = crate::playback::player::main_session(ui)
                    .expect("abandon_unstarted must restore the connecting session instead of calling stop_surface(0)");
                assert_ne!(
                    restored_session, connecting_session,
                    "restore_after_sports_stage should reauthorize the parked connecting session"
                );
                assert_eq!(
                    crate::root::player::playing_untracked(ui),
                    Some(0),
                    "abandon_unstarted must keep channel 0 on the main surface"
                );
                assert!(
                    untracked(|| crate::root::player::can_return(ui)),
                    "Return to player must remain available after abandon_unstarted"
                );
                assert!(
                    watch.pending.with_untracked(|slot| slot.is_none()),
                    "abandon_unstarted must clear watch.pending after retiring verified Select"
                );

                // 4. Even when `watch.pending` carried a `prior_live` from an earlier Ready hub
                // game, retiring an unpublished verified Select clears `watch.pending` so
                // leftover `prior_live` cannot steer `returns_to_hub`.
                remember(ui, watch, hub_game);
                assert!(env.runtime.reserve_viewing(0, env.source_id));
                let rev2 = env
                    .runtime
                    .viewing_reservation_revision(0)
                    .expect("second staged reservation");
                let verified_id2 = crate::root::sports_tune::install_test_pending_select(
                    ui,
                    &epoch,
                    rev2,
                    restored_session,
                )
                .expect("second pending verified select");
                watch.pending.set(Some(Pending {
                    id: verified_id2,
                    selection: Selection {
                        game: choice_game,
                        ask: false,
                        overlap: false,
                        fullscreen: None,
                        replay: false,
                    },
                    prior_live: Some(PriorLive::from_parts(ch0_key, ch0_id)),
                }));
                hand_off_to_channel(ui);
                assert_eq!(
                    crate::root::player::playing_untracked(ui),
                    Some(0),
                    "handoff must resume the staged predecessor"
                );
                let handoff = crate::playback::player::main_session(ui);
                crate::root::live_tune::play_recent(ui, 0);
                assert_eq!(crate::playback::player::main_session(ui), handoff);
                assert!(watch.pending.with_untracked(|slot| slot.is_none()));
                assert_eq!(
                    returns_to_hub(ui),
                    None,
                    "leftover prior_live must not steer returns_to_hub after handoff"
                );

                fx.dispose();
            })
        });
    }
}

#[cfg(test)]
mod replay_title_tests {
    use super::*;
    use crate::kit::listing_labels::ReplayLabels;
    use crate::stores::sports::{Hooks, SportsControl, SportsStore};
    use iptv_core::{guide::Listing, sports::Interval};

    #[test]
    fn missing_matchup_uses_a_safe_title_before_replay_registration() {
        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
        let (owner, ()) = nsh_core::element::create_root(|| {
            crate::kit::i18n::in_language("en", || {
                let ui = Owner::current();
                crate::stores::window::FixtureStores::default().provide();
                let interval = Interval::new(100, 400).unwrap();
                let store = SportsStore::new(
                    Hooks::default(),
                    crate::stores::surfaces::SurfacesStore::new(),
                    200,
                    interval,
                    interval,
                );
                crate::root::sports::provide_test_hub(store);
                store.control(SportsControl::Scores);
                let option = WatchOption {
                    event: EventKey("generated".into()),
                    channel: Identity {
                        source: 1,
                        incarnation: "local".into(),
                        channel: "b".into(),
                    },
                    airing: interval,
                    revision: String::new(),
                    name: "Local B 2:1".into(),
                    status: WatchStatus::Confirmed,
                };
                assert_eq!(channel_name(ui, &option), "Local B 2:1");
                let (title, _, _) = labels(ui, &option, None);
                let replay = ReplayLabels {
                    title,
                    channel: "Channel".into(),
                    league: None,
                    fixture_replay: None,
                    verification_hint: None,
                };
                let scored = Listing::Title("Northport 2-1 Lake City (FT)".to_owned());
                assert_eq!(replay.listing(Some(scored)), "Channel");
            });
        });
        owner.dispose();
    }
}
