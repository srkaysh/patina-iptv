//! Cross-feature VOD coordinator: connects [`VodStore`] with on-demand
//! playback progress, full-screen return-to-details, and library import state.

use iptv_core::vod::{Key, Kind, Shelf};
use iptv_presentation::vod::{ImportProblem, SourceVod};
use iptv_runtime::model::ImportErrorKind;
use nsh_core::prelude::Owner;

use crate::kit::overlay::Overlay;
use crate::stores::vod::Watched;
use crate::stores::window::{WindowLookup, WindowSet};
use crate::wiring::data::Activity;

fn store(window: WindowLookup) -> Option<crate::stores::vod::VodStore> {
    window.main(|main| main.vod)
}

/// Opens the selected on-demand library in the main window.
pub(crate) fn open(owner: Owner, kind: Kind) {
    if let Some(vod) = store(owner.run(WindowSet::lookup)) {
        vod.open(kind);
    }
}

/// Opens the selected on-demand shelf in the main window.
pub(crate) fn open_shelf(owner: Owner, shelf: Shelf) {
    if let Some(vod) = store(owner.run(WindowSet::lookup)) {
        vod.open_shelf(shelf);
    }
}

/// Back from a movie or episode playing full screen: its details reopen over
/// the same player, with the played episode chosen.
pub(crate) fn return_from_player(ui: nsh_core::prelude::Owner) -> bool {
    let Some(vod) = store(ui.run(WindowSet::lookup)) else {
        return false;
    };
    let Some((details, played, saved)) = crate::root::player::player(ui).vod.with_untracked(|p| {
        p.as_ref()
            .map(|(p, _)| (p.details.clone(), p.key.clone(), p.last_saved_ms.is_some()))
    }) else {
        return false;
    };
    if !vod.returns_to_untracked(&details.item.key) {
        return false;
    }
    vod.return_from_player(details, &played, saved);
    crate::root::chrome::apply(
        ui,
        crate::root::chrome::ChromeCommand::ApplyMode(crate::kit::mode::Action::ReturnToBrowse),
    );
    true
}

/// Whether Back from the title playing full screen returns to its details, and
/// to which library (for the visible back button's label).
pub(crate) fn returns_to(ui: nsh_core::prelude::Owner) -> Option<Kind> {
    let vod = store(ui.run(WindowSet::lookup))?;
    crate::root::player::player(ui).vod.with(|p| {
        p.as_ref().and_then(|(p, _)| {
            let item = &p.details.item.key;
            vod.returns_to(item).then_some(item.kind)
        })
    })
}

/// Where the viewer is as a playing episode of `series` ends.
pub(crate) fn where_watched(ui: nsh_core::prelude::Owner, series: &Key) -> Watched {
    let details = crate::wiring::navigation::top_overlay(ui) == Some(Overlay::Vod)
        && store(ui.run(WindowSet::lookup)).is_some_and(|vod| vod.details_item_is(series));
    if details {
        Watched::Details
    } else if crate::root::chrome::mode_untracked(ui) == crate::ViewMode::Fullscreen
        && !crate::wiring::navigation::overlay_open(ui, Overlay::covers_video)
    {
        Watched::FullScreen
    } else {
        Watched::Elsewhere
    }
}

/// Observes on-demand playback progress, persists checkpoints, and hands
/// episode-end events to [`VodStore`].
pub(crate) fn observe(
    owner: Owner,
    native: crate::playback::player::Player,
    sample: Option<iptv_core::on_demand::Progress>,
    ended: bool,
    closing: bool,
) {
    let mut finished = None;
    let mut apply = None;
    native.vod.update(|value| {
        let Some((playing, source)) = value else {
            return;
        };
        let (just_ended, continuation) =
            iptv_runtime::Runtime::prepare_vod_observation(playing, source, sample, ended, closing);
        apply = continuation;
        if just_ended {
            finished = Some(playing.clone());
        }
    });
    if let Some(apply) = apply {
        apply(&crate::wiring::runtime_owner::runtime());
    }
    if let Some(p) = finished
        && let Some((next_key, next_season)) = p
            .details
            .next_episode(&p.key)
            .map(|next| (next.key.clone(), next.season))
        && let Some(vod) = store(owner.run(WindowSet::lookup))
    {
        vod.on_episode_ended(p.key, p.details, next_key, next_season);
    }
}

fn problem(kind: ImportErrorKind) -> ImportProblem {
    match kind {
        ImportErrorKind::Network | ImportErrorKind::Timeout => ImportProblem::Network,
        ImportErrorKind::HttpStatus => ImportProblem::Refused,
        ImportErrorKind::AccountRejected
        | ImportErrorKind::AuthFailed
        | ImportErrorKind::Blocked => ImportProblem::Access,
        ImportErrorKind::InvalidBody => ImportProblem::Format,
        ImportErrorKind::Canceled => ImportProblem::Stopped,
        _ => ImportProblem::Other,
    }
}

/// Every enabled playlist as the VOD empty-state model reads them for `kind`.
pub(crate) fn source_vods(
    owner: Owner,
    shared: crate::stores::shared::SharedStore,
    kind: Kind,
) -> Vec<SourceVod> {
    shared.library_version();
    let settings = crate::wiring::settings_wiring::read(owner);
    let playlists = crate::wiring::runtime_owner::runtime()
        .playlists()
        .unwrap_or_default();
    let activity = shared.library_activity();
    playlists
        .iter()
        .filter(|p| p.policy.enabled)
        .map(|p| {
            let target = iptv_settings::Target::playlist(p.id.0.to_string());
            let imports = settings.bool(iptv_settings::keys::PLAYLISTS_INCLUDE_VOD, &target);
            source_vod(p, kind, imports, activity.get(&p.id))
        })
        .collect()
}

fn source_vod(
    p: &crate::wiring::data::Playlist,
    kind: Kind,
    imports: bool,
    activity: Option<&Activity>,
) -> SourceVod {
    use iptv_providers::model::SourceKind;
    let (has_titles, list_failed) = if kind == Kind::Series {
        let embedded = (p.kind == SourceKind::Stalker)
            .then_some(p.movies_failed)
            .flatten();
        (p.has_series, p.series_failed.or(embedded))
    } else {
        (p.has_movies, p.movies_failed)
    };
    let stored = p.failed.map(|(kind, _)| kind).or(list_failed);
    let session = match activity {
        Some(Activity::Done(Err(f))) => Some(ImportProblem::from(f.kind)),
        _ => None,
    };
    SourceVod {
        source: p.id.0,
        eligible: p.kind != SourceKind::M3u,
        imports_enabled: imports || p.kind == SourceKind::Emby,
        importing: matches!(activity, Some(Activity::Running(_) | Activity::Checking(_))),
        failed: match (stored, session) {
            (Some(ImportErrorKind::Other) | None, Some(now)) => Some(now),
            (stored, _) => stored.map(problem),
        },
        has_titles,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iptv_presentation::wizard::{FailureKind, ImportFailure};
    use iptv_providers::model::SourceKind;
    use iptv_runtime::model::SourceId;

    fn playlist(kind: SourceKind) -> crate::wiring::data::Playlist {
        crate::wiring::data::Playlist {
            incarnation: "generated".into(),
            id: SourceId(1),
            name: "Synthetic".into(),
            kind,
            channels: 1,
            has_movies: false,
            has_series: false,
            movies_failed: None,
            series_failed: None,
            updated_at: None,
            failed: None,
            guides: Vec::new(),
            guide_failed: false,
            user_agent: None,
            from_file: false,
            linked: false,
            policy: Default::default(),
        }
    }

    fn failed(kind: FailureKind) -> Activity {
        Activity::Done(Err(ImportFailure::new(kind)))
    }

    #[test]
    fn a_stalker_movie_list_failure_also_leaves_shows_failed() {
        let mut p = playlist(SourceKind::Stalker);
        p.movies_failed = Some(ImportErrorKind::HttpStatus);
        let shows = source_vod(&p, Kind::Series, true, None);
        assert_eq!(shows.failed, Some(ImportProblem::Refused));
        p.kind = SourceKind::Xtream;
        assert_eq!(source_vod(&p, Kind::Series, true, None).failed, None);
        assert_eq!(
            source_vod(&p, Kind::Movie, true, None).failed,
            Some(ImportProblem::Refused)
        );
    }

    #[test]
    fn the_precise_stored_kind_wins_unless_the_attempt_never_reached_the_store() {
        let mut p = playlist(SourceKind::Xtream);
        p.failed = Some((ImportErrorKind::HttpStatus, None));
        let same = failed(FailureKind::Network);
        assert_eq!(
            source_vod(&p, Kind::Movie, true, Some(&same)).failed,
            Some(ImportProblem::Refused)
        );
        p.failed = Some((ImportErrorKind::Other, None));
        let busy = failed(FailureKind::Busy);
        assert_eq!(
            source_vod(&p, Kind::Movie, true, Some(&busy)).failed,
            Some(ImportProblem::Busy)
        );
        p.failed = None;
        assert_eq!(
            source_vod(&p, Kind::Movie, true, Some(&busy)).failed,
            Some(ImportProblem::Busy)
        );
        assert!(source_vod(&p, Kind::Movie, true, Some(&Activity::Running(None))).importing);
    }

    #[test]
    fn provider_eligibility_agrees_with_the_rail_even_with_imports_off() {
        use iptv_presentation::{
            browse::live_only,
            vod::{EmptyAction, VodState},
        };
        for (provider, eligible, forced) in [
            (SourceKind::M3u, false, false),
            (SourceKind::Stalker, true, false),
            (SourceKind::Xtream, true, false),
            (SourceKind::Emby, true, true),
        ] {
            assert_eq!(live_only([(provider, true)]), !eligible);
            assert!(live_only([(provider, false)]));
            for kind in [Kind::Movie, Kind::Series, Kind::Episode] {
                for enabled in [false, true] {
                    let mut p = playlist(provider);
                    p.id = SourceId(17);
                    let source = source_vod(&p, kind, enabled, None);
                    assert_eq!(source.eligible, eligible);
                    assert_eq!(source.imports_enabled, enabled || forced);
                    let action = if !eligible {
                        EmptyAction::AddPlaylist
                    } else if enabled || forced {
                        EmptyAction::Refresh(17)
                    } else {
                        EmptyAction::PlaylistSettings(17)
                    };
                    assert_eq!(VodState::of(&[source]).action(), Some(action));
                    p.has_movies = kind != Kind::Series;
                    p.has_series = !p.has_movies;
                    let retained = source_vod(&p, kind, enabled, Some(&Activity::Checking(None)));
                    assert!(retained.has_titles && retained.importing);
                    assert_eq!(VodState::of(&[retained]) == VodState::Available, eligible);
                }
            }
        }
        assert!(!live_only([]));
    }

    #[test]
    fn stored_failures_and_session_results_keep_their_precedence() {
        use ImportErrorKind as E;
        use ImportProblem as P;
        let mut p = playlist(SourceKind::Stalker);
        p.movies_failed = Some(E::Network);
        p.series_failed = Some(E::InvalidBody);
        let busy = failed(FailureKind::Busy);
        assert_eq!(
            source_vod(&p, Kind::Series, true, Some(&busy)).failed,
            Some(P::Format)
        );
        assert_eq!(
            source_vod(&p, Kind::Episode, true, Some(&busy)).failed,
            Some(P::Network)
        );
        for (stored, expected) in [
            (E::Other, P::Busy),
            (E::InvalidConfig, P::Other),
            (E::FileUnavailable, P::Other),
            (E::Timeout, P::Network),
            (E::Network, P::Network),
            (E::AccountRejected, P::Access),
            (E::AuthFailed, P::Access),
            (E::Blocked, P::Access),
            (E::HttpStatus, P::Refused),
            (E::InvalidBody, P::Format),
            (E::Canceled, P::Stopped),
        ] {
            for when in [None, Some(0), Some(86_399), Some(86_400), Some(i64::MAX)] {
                p.failed = Some((stored, when));
                assert_eq!(
                    source_vod(&p, Kind::Series, true, Some(&busy)).failed,
                    Some(expected)
                );
            }
        }
    }

    #[test]
    fn only_a_failed_refresh_supplies_a_session_error_and_order_selects_retry() {
        use iptv_presentation::vod::{EmptyAction, VodState};
        let mut p = playlist(SourceKind::Xtream);
        for activity in [
            Activity::Rejected(ImportFailure::new(FailureKind::Network)),
            Activity::Done(Ok(Default::default())),
        ] {
            let source = source_vod(&p, Kind::Movie, true, Some(&activity));
            assert!(!source.importing);
            assert_eq!(source.failed, None);
        }
        let busy = source_vod(&p, Kind::Movie, true, Some(&failed(FailureKind::Busy)));
        p.id = SourceId(42);
        let stopped = source_vod(&p, Kind::Movie, true, Some(&failed(FailureKind::Canceled)));
        assert_eq!(stopped.failed, Some(ImportProblem::Stopped));
        assert_eq!(
            VodState::of(&[busy, stopped]).action(),
            Some(EmptyAction::Retry(1))
        );
        assert_eq!(
            VodState::of(&[stopped, busy]).action(),
            Some(EmptyAction::Retry(42))
        );
        assert_eq!(
            VodState::of(&[
                busy,
                source_vod(&p, Kind::Movie, true, Some(&Activity::Running(None)))
            ]),
            VodState::Importing
        );
        p.incarnation = "replacement".into();
        assert_eq!(source_vod(&p, Kind::Movie, true, None).source, 42);
    }
}
