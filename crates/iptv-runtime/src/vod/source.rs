use crate::{Runtime, model::Activity};
use iptv_core::{add_playlist::FailureKind, vod::Kind};
use iptv_library::{Playlist, VodCatalog};

impl Runtime {
    /// Read the selected catalog from the same playlist and activity snapshot.
    /// A failed refresh may have a more specific session error than the store.
    /// Rejected replacement details leave the current playlist untouched.
    pub fn vod_source_import(
        p: &Playlist,
        kind: Kind,
        imports: bool,
        activity: Option<&Activity>,
    ) -> (VodCatalog, Option<FailureKind>) {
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
            Some(Activity::Done(Err(f))) => Some(f.kind),
            _ => None,
        };
        let catalog = VodCatalog {
            source: p.id,
            eligible: p.kind.supports_vod(),
            imports_enabled: imports || p.kind == SourceKind::Emby,
            has_titles,
            importing: matches!(activity, Some(Activity::Running(_) | Activity::Checking(_))),
            failed: stored,
        };
        (catalog, session)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iptv_core::add_playlist::ImportFailure;
    use iptv_library::{ImportErrorKind as Error, SourceId};
    use iptv_providers::model::SourceKind;

    fn playlist(kind: SourceKind) -> Playlist {
        Playlist {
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

    #[test]
    fn source_import_keeps_the_stored_and_session_failures_distinct() {
        let mut p = playlist(SourceKind::Stalker);
        p.movies_failed = Some(Error::Timeout);
        let busy = Activity::Done(Err(ImportFailure::new(FailureKind::Busy)));
        let read = |p: &Playlist| Runtime::vod_source_import(p, Kind::Series, true, Some(&busy));
        assert_eq!(read(&p).0.failed, Some(Error::Timeout));
        p.kind = SourceKind::Xtream;
        assert_eq!(read(&p).0.failed, None);
        p.series_failed = Some(Error::InvalidBody);
        assert_eq!(read(&p).0.failed, Some(Error::InvalidBody));
        p.failed = Some((Error::Other, Some(0)));
        let (catalog, session) = read(&p);
        assert_eq!(catalog.failed, Some(Error::Other));
        assert_eq!(session, Some(FailureKind::Busy));
        assert!(!catalog.importing);
    }

    #[test]
    fn source_capability_is_independent_of_toggle_and_activity() {
        for (kind, eligible, forced) in [
            (SourceKind::M3u, false, false),
            (SourceKind::Emby, true, true),
            (SourceKind::Stalker, true, false),
            (SourceKind::Xtream, true, false),
        ] {
            let mut p = playlist(kind);
            p.has_movies = true;
            for imports in [false, true] {
                let activity = Activity::Checking(None);
                let (catalog, session) =
                    Runtime::vod_source_import(&p, Kind::Movie, imports, Some(&activity));
                assert_eq!(catalog.eligible, eligible);
                assert_eq!(catalog.imports_enabled, forced || imports);
                assert_eq!(catalog.source, p.id);
                assert!(catalog.importing && catalog.has_titles);
                assert_eq!(session, None);
            }
        }
    }
}
