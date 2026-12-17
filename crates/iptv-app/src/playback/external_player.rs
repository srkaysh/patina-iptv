//! Handoff for an explicit channel choice in a group with external playback.
use crate::kit::tune_ticket::TuneGroup;
use crate::{Playback, ViewMode, host, kit::i18n::tr};
use iptv_core::guide::{Program, Schedule};
use iptv_core::parental::Target;
use iptv_guide::choice::DelayedChoice;
use iptv_guide::playback::ResolutionAuthority;
use iptv_presentation::external_player::{Handoff, transfer_held, unresolved};
use iptv_presentation::lists::{Entry, ListId};
use iptv_runtime::Runtime;
use iptv_runtime::model::{ResolveFailure, StreamPurpose};
use nsh_core::prelude::{Owner, untracked};
use std::rc::Rc;

use crate::root::external_player::ExternalTransport;

pub fn enforce(owner: Owner) {
    let Some(active) = crate::root::external_player::active(owner) else {
        return;
    };
    if active.transport.session.is_retired() {
        clear_retired(owner, &active.handoff);
        return;
    }
    if !active.transport.session.is_open() {
        return;
    }
    if !crate::wiring::runtime_owner::runtime().parental_allowed(&active.handoff.target) {
        active.transport.session.close();
        return;
    }
    let runtime = crate::wiring::runtime_owner::runtime();
    crate::wiring::tasks::spawn_in_app(async move {
        let allowed = runtime
            .external_playback_allowed(active.transport.authority, active.transport.group)
            .await;
        if !matches!(allowed, Ok(true))
            && crate::root::external_player::is_active(owner, active.handoff.ticket)
        {
            active.transport.session.close();
        }
    });
}

/// Whether the pending or the active handoff still holds the parental
/// transfer of `target`, read once from both slots for [`transfer_held`].
fn transfer_still_held(owner: Owner, target: &Target) -> bool {
    let pending = pending_target(owner);
    let active = crate::root::external_player::active(owner);
    transfer_held(
        target,
        pending.as_ref(),
        active
            .as_ref()
            .map(|active| (&active.handoff.target, active.transport.session.is_open())),
    )
}

fn clear_retired(owner: Owner, handoff: &Handoff) {
    if crate::root::external_player::clear_active(owner, handoff.ticket)
        && !transfer_still_held(owner, &handoff.target)
    {
        crate::wiring::runtime_owner::runtime().parental_end_transfer(&handoff.target);
    }
}

pub(crate) fn pending_target(owner: Owner) -> Option<Target> {
    crate::root::external_player::pending_target(owner)
}

pub(crate) fn handoff_target(ui: nsh_core::prelude::Owner) -> Option<Target> {
    pending_target(ui).or_else(|| {
        crate::root::external_player::active(ui)
            .filter(|active| active.transport.session.is_open())
            .map(|active| active.handoff.target)
    })
}

pub(crate) fn is_playing(owner: Owner) -> bool {
    crate::root::external_player::is_playing(owner)
}

pub(crate) fn returned(owner: Owner) {
    stop(owner);
    host::external_player_returned();
}

pub(crate) fn stop(owner: Owner) {
    cancel_pending(owner);
    if let Some(active) = crate::root::external_player::active(owner) {
        active.transport.session.close();
        crate::wiring::runtime_owner::runtime().parental_end_transfer(&active.handoff.target);
    }
}

pub(crate) fn clear_pending_target(owner: Owner, ticket: Option<u64>) {
    let Some(target) = crate::root::external_player::clear_pending(owner, ticket) else {
        return;
    };
    if !transfer_still_held(owner, &target) {
        crate::wiring::runtime_owner::runtime().parental_end_transfer(&target);
    }
}

struct PendingHandoff {
    ui: nsh_core::prelude::Owner,
    ticket: u64,
    owner: Rc<iptv_runtime::Runtime>,
}

impl PendingHandoff {
    fn new(ui: nsh_core::prelude::Owner, ticket: u64, owner: Rc<iptv_runtime::Runtime>) -> Self {
        Self { ui, ticket, owner }
    }

    fn mark(&self, target: Target) {
        crate::root::external_player::mark_pending(self.ui, self.ticket, target);
    }

    fn return_to_internal(&self, target: &Target) {
        if pending_target(self.ui).as_ref() == Some(target) {
            // The existing per-use grant follows the same content back to
            // the native player. Ui::play still checks its ordinary gates.
            let _ = crate::root::external_player::clear_pending(self.ui, Some(self.ticket));
        }
    }
}

impl Drop for PendingHandoff {
    fn drop(&mut self) {
        crate::wiring::runtime_owner::with_runtime(self.owner.clone(), || {
            clear_pending_target(self.ui, Some(self.ticket))
        });
    }
}

struct PreviousPlayback {
    /// What it was playing, judged like a delayed open: the same live identity
    /// (or archive program), wherever its row is now.
    choice: crate::playback::player::OpenTarget,
    /// The channel's record when it was captured: the ids the parental
    /// check and the handoff ask about.
    authority: ResolutionAuthority,
    mode: ViewMode,
}

impl PreviousPlayback {
    fn capture(ui: nsh_core::prelude::Owner) -> Option<Self> {
        let play = crate::root::player::surface_play_untracked(ui);
        let channel = play.channel()?;
        let schedule = crate::wiring::runtime_owner::schedule();
        let authority = Runtime::playback_authority(&*schedule, channel)?;
        let archive = match play.playback() {
            Playback::Live => None,
            Playback::CatchUp {
                start,
                offset,
                window,
            } => Some(crate::playback::player::PendingArchive::capture(
                &*schedule, channel, start, offset, window,
            )?),
        };
        Some(Self {
            choice: crate::playback::player::OpenTarget::previous(
                DelayedChoice::live(&*schedule, schedule.channel_key(channel)?)?,
                archive,
            ),
            authority,
            mode: crate::root::chrome::mode_untracked(ui),
        })
    }

    fn remap(&self, schedule: &dyn Schedule) -> Option<(usize, Playback)> {
        self.choice.remap(schedule)
    }

    async fn restore(self, pending: &PendingHandoff, current: impl Fn() -> bool) {
        let source = iptv_library::SourceId(self.authority.source());
        let channel = self.authority.channel().id.as_str();
        if !matches!(
            pending
                .owner
                .live_channel_allowed(source, channel.to_owned())
                .await,
            Ok(true)
        ) {
            return;
        }
        let ui = pending.ui;
        if !current() || taken(ui) {
            return;
        }
        let Some((channel, playback)) = self.remap(&*crate::wiring::runtime_owner::schedule())
        else {
            return;
        };
        if !crate::playback::player::allow_guide_channel(channel) {
            return;
        }
        let Some(target) = crate::wiring::viewing::live_target(ui, channel) else {
            return;
        };
        if !pending.owner.parental_allowed(&target) {
            return;
        }
        pending.return_to_internal(&target);
        crate::playback::tune_entry::tune_channel(ui, channel, playback, TuneGroup::Continue);
        if crate::root::player::playing_untracked(ui) == Some(channel) {
            crate::root::chrome::apply(
                ui,
                crate::root::chrome::ChromeCommand::ApplyMode(crate::kit::mode::Action::Restore(
                    self.mode,
                )),
            );
        } else {
            pending.owner.parental_end_transfer(&target);
        }
    }
}

/// Something started while the external player ran (a channel, a movie, a
/// recording, or another external session): the channel it interrupted is
/// not restored over that.
fn taken(ui: nsh_core::prelude::Owner) -> bool {
    crate::root::player::surface_play_untracked(ui).has_active_playback()
        || crate::root::external_player::active(ui).is_some()
}

fn group(owner: nsh_core::prelude::Owner) -> Option<(ListId, usize)> {
    let schedule = crate::wiring::runtime_owner::schedule();
    let entry = crate::root::guide::list_entry_untracked(owner);
    let Entry::Group(group) = Entry::at(entry) else {
        return None;
    };
    schedule
        .group_preferences(group)
        .external_player
        .then(|| (ListId::of(entry, &*schedule), group))
}

pub fn cancel_pending(owner: Owner) {
    crate::wiring::runtime_owner::runtime().cancel_stream_resolution(StreamPurpose::External);
    crate::root::external_player::supersede(owner);
    clear_pending_target(owner, None);
    if let Some(active) = crate::root::external_player::active(owner)
        && active.transport.session.is_retired()
    {
        clear_retired(owner, &active.handoff);
    }
}

pub fn maybe_open(ui: nsh_core::prelude::Owner, channel: usize, archive: Option<Program>) -> bool {
    matches!(open_from(ui, channel, archive, None), Outcome::Handled)
}

pub(crate) use iptv_presentation::external_player::Outcome;

pub(crate) fn open_archive(
    ui: nsh_core::prelude::Owner,
    choice: Rc<crate::playback::archive_playback::Choice>,
) -> Outcome {
    let Some((channel, program)) = choice.resolve(ui) else {
        return unresolved(true);
    };
    if !choice.external_context(ui) {
        return Outcome::Internal;
    }
    open_from(ui, channel, Some(program), Some(choice))
}

/// Archive fallback calls this only after authorization starts playback.
pub(crate) fn missing_handler(owner: nsh_core::prelude::Owner, list: ListId) {
    crate::wiring::navigation::offer_external_player_reset(owner, list);
    crate::kit::toast::notify(tr(
        "No external player is installed, so this channel plays here.",
    ));
}

pub(crate) fn open_from(
    ui: nsh_core::prelude::Owner,
    channel: usize,
    archive: Option<Program>,
    choice: Option<Rc<crate::playback::archive_playback::Choice>>,
) -> Outcome {
    if !host::EXTERNAL_PLAYER || crate::root::player::surface(ui) != Some(0) {
        return Outcome::Internal;
    }
    let Some((list, group_index)) = group(ui) else {
        return Outcome::Internal;
    };
    // Whether this start is a guide archive choice, read once for the route.
    let archive_choice = choice.is_some();
    let cast = super::player::cast_playback(ui);
    if archive.is_some() || archive_choice {
        if cast.refuse_local_playback() {
            return Outcome::Handled;
        }
    } else if untracked(|| cast.restriction()).is_some() {
        return Outcome::Internal;
    }
    let schedule = crate::wiring::runtime_owner::schedule();
    if !schedule.group_channels(group_index).contains(&channel) {
        return unresolved(archive_choice);
    }
    // The player chosen for this group may have been removed since: the
    // caller plays the channel here instead, and the viewer may turn the
    // group's preference off.
    let available = host::external_player_available();
    if !available && !archive_choice {
        missing_handler(ui, list);
        return Outcome::Internal;
    }
    let owner = crate::wiring::runtime_owner::runtime();
    let Some(target) = crate::wiring::viewing::live_target(ui, channel) else {
        return unresolved(archive_choice);
    };
    let Some((epg, local)) = iptv_guide::combined::epg_channel(&*schedule, channel) else {
        return unresolved(archive_choice);
    };
    let Some(authority) = epg.resolution_authority(local) else {
        return unresolved(archive_choice);
    };
    let Some((_, group_id)) =
        crate::wiring::data::combined::owner(&owner, &schedule.group_key(group_index))
    else {
        return unresolved(archive_choice);
    };
    let Some(same_channel) = schedule
        .channel_key(channel)
        .and_then(|key| DelayedChoice::live(&*schedule, key))
    else {
        return unresolved(archive_choice);
    };
    if !available {
        return Outcome::MissingHandler(list);
    }
    if !crate::playback::player::allow_guide_channel(channel) {
        return Outcome::Handled;
    }
    let at = archive.map(|p| iptv_core::guide::unix_of(&*schedule, p.start));
    let clock = iptv_runtime::time::playback_clock(crate::kit::clock::wall_unix(), at);
    let epoch = schedule.epoch_unix();
    let epg_offset = epg.epg_offset_minutes(local);
    let expected = authority;
    let guarded = choice.clone();
    let resolve = move || {
        handoff_resolution(
            ui,
            &same_channel,
            archive,
            choice.as_deref(),
            epg_offset,
            epoch,
            clock,
        )
    };
    cancel_pending(ui);
    let ticket = crate::root::external_player::request_untracked(ui);
    crate::playback::browse_playback::hold(ui);
    let current = move || {
        crate::root::external_player::request_untracked(ui) == ticket
            && untracked(|| cast.restriction()).is_none()
            && group(ui).is_some_and(|(now, _)| now == list)
            && guarded
                .as_ref()
                .is_none_or(|choice| choice.resolve_handoff(ui).is_some())
    };
    let before_prompt = current.clone();
    let protected = target.clone();
    let admitted = move || {
        if !current() {
            return;
        }
        let Some((resolution, context)) = resolve() else {
            unavailable();
            return;
        };
        let owner = crate::wiring::runtime_owner::runtime();
        crate::wiring::tasks::spawn_in_app(async move {
            let source = match owner
                .resolve_stream(StreamPurpose::External, resolution, context)
                .await
            {
                Ok(source) => source,
                Err(ResolveFailure::Cancelled) => return,
                Err(_) => {
                    if current() {
                        unavailable();
                    }
                    return;
                }
            };
            if !current() {
                return;
            }
            connect_handoff(
                ui, owner, ticket, target, expected, group_id, source, cast, current, resolve,
            )
            .await;
        });
    };
    crate::wiring::navigation::request_if(
        ui,
        protected,
        move || !archive_choice || before_prompt(),
        admitted,
    );
    Outcome::Handled
}

/// What the external handoff opens when it runs: the channel `same_channel`
/// names now (by its live identity, owner decision 26, wherever its row is),
/// resolved for the captured archive choice or live. `None` when the choice no
/// longer names a channel here.
fn handoff_resolution(
    ui: nsh_core::prelude::Owner,
    same_channel: &DelayedChoice,
    archive: Option<Program>,
    choice: Option<&crate::playback::archive_playback::Choice>,
    epg_offset: i32,
    epoch: i64,
    clock: iptv_guide::playback::Clock,
) -> Option<(
    iptv_guide::playback::Resolution,
    Option<Rc<iptv_guide::playback::PlaybackContext>>,
)> {
    let schedule = crate::wiring::runtime_owner::schedule();
    let channel = same_channel.remap(&*schedule)?.row();
    let (epg, local) = iptv_guide::combined::epg_channel(&*schedule, channel)?;
    if archive.is_some() && epg.epg_offset_minutes(local) != epg_offset {
        return None;
    }
    let (archive, clock) = if let Some(choice) = choice {
        let (selected, program) = choice.resolve_handoff(ui)?;
        if selected != channel {
            return None;
        }
        if let Some(window) = choice.window() {
            let clock =
                iptv_runtime::time::playback_clock(crate::time::wall_unix(), Some(window.start));
            return Some((
                epg.resolve_archive(local, window, 0, clock)?,
                epg.shared_playback(),
            ));
        }
        let clock = iptv_runtime::time::playback_clock(
            crate::time::wall_unix(),
            Some(iptv_core::guide::unix_of(&*schedule, program.start)),
        );
        let offset = epg.minute(schedule.epoch_unix());
        (
            Some(Program {
                start: program.start + offset,
                end: program.end + offset,
            }),
            clock,
        )
    } else {
        (
            archive.map(|p| {
                let offset = epg.minute(epoch);
                Program {
                    start: p.start + offset,
                    end: p.end + offset,
                }
            }),
            clock,
        )
    };
    Some((epg.resolve(local, archive, clock), epg.shared_playback()))
}

#[allow(clippy::too_many_arguments)]
async fn connect_handoff(
    ui: nsh_core::prelude::Owner,
    owner: Rc<Runtime>,
    ticket: u64,
    target: Target,
    expected: ResolutionAuthority,
    group_id: String,
    mut source: iptv_core::playback::PlaySource,
    cast: crate::wiring::cast_playback::CastPlayback,
    current: impl Fn() -> bool,
    resolve: impl Fn() -> Option<(
        iptv_guide::playback::Resolution,
        Option<Rc<iptv_guide::playback::PlaybackContext>>,
    )>,
) {
    owner.apply_user_agent(&mut source.headers);
    source.allow_https_downgrade = owner.allows_https_downgrade();
    let pending = PendingHandoff::new(ui, ticket, owner.clone());
    let handoff = host::connect_external_player(source, || {
        if current() {
            pending.mark(target.clone());
            true
        } else {
            false
        }
    })
    .await;
    if !current() {
        return;
    }
    let Some(handoff) = handoff else {
        unavailable();
        return;
    };
    let verified = owner
        .external_playback_allowed(expected.clone(), group_id.clone())
        .await;
    if !current() {
        return;
    }
    if !handoff.is_open()
        || !matches!(verified, Ok(true))
        || !owner.parental_allowed(&target)
        || resolve().is_none()
    {
        unavailable();
        return;
    }
    if let Some(previous) = crate::root::external_player::active(ui) {
        previous.transport.session.close_and_wait().await;
        clear_retired(ui, &previous.handoff);
        if !current() {
            return;
        }
        if !handoff.is_open() {
            unavailable();
            return;
        }
    }
    let Some(lease) = owner.reserve_external_viewing(iptv_library::SourceId(target.source)) else {
        crate::kit::toast::notify(tr(
            "No provider connection available while recording; stop a recording or check Streams at once",
        ));
        return;
    };
    let previous = PreviousPlayback::capture(ui);
    crate::playback::interruption::viewer_acted(ui);
    crate::playback::player_keys::stopped_for_external(ui, &target);
    owner.retire_viewing_inputs(0).await;
    if !current() {
        return;
    }
    let approval = owner
        .authorize_external_playback(expected.clone(), group_id.clone())
        .await;
    if !current() {
        return;
    }
    let session = match (handoff, lease) {
        (handoff, lease)
            if handoff.is_open()
                && owner.parental_allowed(&target)
                && resolve().is_some()
                && matches!(approval, Ok(Some(approval)) if approval.is_current()) =>
        {
            handoff.allow(lease)
        }
        // Release the handoff and lease before attempting recovery.
        _ => None,
    };
    if let Some(session) = session {
        let transport = ExternalTransport {
            authority: expected,
            group: group_id,
            session,
        };
        let handoff = Handoff { ticket, target };
        if !crate::root::external_player::activate(ui, handoff.clone(), transport.clone()) {
            transport.session.close();
            return;
        }
        cast.clear_interruption();
        crate::wiring::tasks::spawn_in_app(async move {
            transport.session.wait_retired().await;
            clear_retired(ui, &handoff);
        });
    } else {
        unavailable();
        if let Some(previous) = previous {
            previous.restore(&pending, current).await;
        }
    }
}

fn unavailable() {
    crate::kit::toast::notify(tr("Could not open this channel in an external player."));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::root::player::PlayerCommand;
    use crate::stores::fakes::playback_controllers_tests::{
        FixtureStores, sample_job, sample_vod,
        seeded::{SeedOptions, run_seeded_async},
        with_fixture,
    };

    const CATCH_UP: Playback = Playback::CatchUp {
        start: 600,
        offset: 0,
        window: None,
    };

    /// No timers, clocks, files or ports: each test reads what the call
    /// wrote on return, in its own fixture owner (`docs/test-stability.md`).
    fn playing(fx: &FixtureStores, channel: usize, playback: Playback) {
        crate::root::player::command(fx.owner, PlayerCommand::SetPlayback(playback));
        crate::root::player::command(fx.owner, PlayerCommand::SetPlaying(Some(channel)));
    }

    /// What the handoff remembers of the interrupted playback: the channel,
    /// and for catch-up the archive position; nothing for nothing. It needs a
    /// schedule with a playback authority, so the seeded runtime serves it.
    #[test]
    fn a_handoff_remembers_the_live_channel_or_the_archive_it_interrupted() {
        run_seeded_async(SeedOptions::default(), |env| {
            Box::pin(async move {
                let fx = FixtureStores::new(std::rc::Rc::clone(&env.runtime));
                let ui = fx.owner;
                assert!(PreviousPlayback::capture(ui).is_none(), "nothing played");

                playing(&fx, 0, Playback::Live);
                let live = PreviousPlayback::capture(ui).expect("a live channel");
                assert!(!live.choice.is_archive(), "live has no archive position");

                playing(&fx, 0, CATCH_UP);
                let archive = PreviousPlayback::capture(ui).expect("a catch-up channel");
                assert!(archive.choice.is_archive(), "catch-up keeps its position");
                fx.dispose();
            })
        });
    }

    /// The interrupted channel is not restored over anything that started
    /// meanwhile: a channel, a movie or a recording.
    #[test]
    fn nothing_is_restored_over_a_channel_a_movie_or_a_recording() {
        with_fixture(|fx| {
            let ui = fx.owner;
            assert!(!taken(ui), "nothing plays: restore may go on");

            playing(&fx, 0, Playback::Live);
            assert!(taken(ui), "a channel plays");
            crate::root::player::command(ui, PlayerCommand::SetPlaying(None));
            assert!(!taken(ui));

            fx.player.vod.set(Some(sample_vod("Generated movie")));
            assert!(taken(ui), "a movie plays");
            fx.player.vod.set(None);
            assert!(!taken(ui));

            fx.player
                .recorded
                .set(Some(sample_job("Generated recording")));
            assert!(taken(ui), "a recording plays");
            fx.player.recorded.set(None);
            assert!(!taken(ui));
            fx.dispose();
        });
    }
}

#[cfg(test)]
mod previous_playback_tests {
    use super::*;
    use crate::playback::player::{
        PendingArchive, test_guides::guide, test_guides::guide_with_logo,
    };

    fn previous(schedule: &dyn Schedule, archive: Option<PendingArchive>) -> PreviousPlayback {
        PreviousPlayback {
            choice: crate::playback::player::OpenTarget::previous(
                DelayedChoice::live(schedule, schedule.channel_key(0).unwrap()).unwrap(),
                archive,
            ),
            authority: Runtime::playback_authority(schedule, 0).unwrap(),
            mode: ViewMode::Guide,
        }
    }

    /// The restore after a failed handoff judges "the same channel" like the
    /// delayed live open (`OpenTarget`, owner decision 26): the key must find
    /// a row with the same live identity (a provider's edit of the record's
    /// other details keeps it), and an archive choice must also remap.
    #[test]
    fn a_restore_names_the_same_channel_by_key_and_live_identity() {
        let epoch = 1_800_000_000;
        let before = guide(false, epoch, "generated-original");
        let live = previous(&before, None);
        let minute = previous(
            &before,
            Some(PendingArchive::capture(&before, 0, -1800, 5, None).unwrap()),
        );

        // A reordered guide moves the row; the restore follows the key.
        let reordered = guide(true, epoch + 86400, "generated-original");
        assert_eq!(live.remap(&reordered), Some((1, Playback::Live)));
        let (row, playback) = minute.remap(&reordered).unwrap();
        assert_eq!(row, 1);
        assert!(matches!(
            playback,
            Playback::CatchUp {
                start: -3240,
                offset: 5,
                window: None
            }
        ));

        // A recreated source is never the same channel.
        let replaced = guide(true, epoch + 86400, "generated-replacement");
        assert!(live.remap(&replaced).is_none());
        assert!(minute.remap(&replaced).is_none());

        // The provider edits the channel's record: the restore goes on, live
        // and minute-based archive alike, as a delayed open does.
        let edited = guide_with_logo(
            false,
            epoch,
            "generated-original",
            "https://example.test/new.png",
        );
        assert_eq!(live.remap(&edited), Some((0, Playback::Live)));
        let (row, playback) = minute.remap(&edited).unwrap();
        assert_eq!(row, 0);
        assert!(matches!(
            playback,
            Playback::CatchUp {
                start: -1800,
                offset: 5,
                window: None
            }
        ));

        // A removed channel has no row.
        assert!(live.remap(&iptv_core::guide::SyntheticSchedule).is_none());
    }

    /// The external handoff's resolve step (E2) judges the channel it opens
    /// by its live identity (owner decision 26), after the PIN or a wait: a
    /// provider's edit of the record's other details opens it, a reorder
    /// follows the key, and a recreated source, another channel id (another
    /// key) or a removed channel opens nothing.
    #[cfg(feature = "test-support")]
    #[test]
    fn the_external_handoff_opens_the_channel_by_its_live_identity() {
        use crate::playback::player::test_guides::guide_with_id;
        use crate::wiring::runtime_owner;
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let (ui, ()) = nsh_core::element::create_root(|| {});
        let directory = tempfile::tempdir().unwrap();
        let runtime = Rc::new(runtime_owner::new_runtime(directory.path().to_owned()));
        runtime_owner::with_runtime(runtime.clone(), || {
            let epoch = 1_800_000_000;
            let before = guide(false, epoch, "generated-original");
            let same_channel =
                DelayedChoice::live(&before, before.channel_key(0).unwrap()).unwrap();
            runtime.set_test_schedule(Rc::new(before));
            let resolve = |schedule: iptv_guide::EpgSchedule| {
                runtime.set_test_schedule(Rc::new(schedule));
                handoff_resolution(
                    ui,
                    &same_channel,
                    None,
                    None,
                    0,
                    epoch,
                    iptv_runtime::time::playback_clock(epoch, None),
                )
            };
            assert!(resolve(guide(false, epoch, "generated-original")).is_some());
            // A reordered guide moves the row; the key follows it.
            assert!(resolve(guide(true, epoch, "generated-original")).is_some());
            // A provider's edit of another detail keeps it the same channel.
            let edited = guide_with_logo(
                false,
                epoch,
                "generated-original",
                "https://example.test/new.png",
            );
            assert!(resolve(edited).is_some());
            // Another channel id is another key; a recreated source and a
            // removed channel are not the same channel either.
            let other_id = guide_with_id(false, epoch, "generated-original", "", "generated-other");
            assert!(resolve(other_id).is_none());
            assert!(resolve(guide(false, epoch, "generated-replacement")).is_none());
            runtime.set_test_schedule(Rc::new(iptv_core::guide::SyntheticSchedule));
            assert!(
                handoff_resolution(
                    ui,
                    &same_channel,
                    None,
                    None,
                    0,
                    epoch,
                    iptv_runtime::time::playback_clock(epoch, None),
                )
                .is_none()
            );
        });
        ui.dispose();
    }
}
