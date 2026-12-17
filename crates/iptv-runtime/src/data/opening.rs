//! Shell effects for an early cached playback start.
use super::{ScheduleUpdate, commit_schedule};
#[cfg(feature = "test-support")]
pub use crate::boundary_delay::BoundaryHold;
use crate::model::{LastWatched, SourceId, StoredSource};
pub use crate::opening::Held;
pub(crate) use crate::opening::send_stored;
use iptv_epg::GuideStore;
use iptv_guide::EpgSchedule;
use std::rc::Rc;

/// Arm the first stored guide screen before a synthetic app is started.
#[cfg(feature = "test-support")]
pub fn hold_first_screen() -> BoundaryHold {
    crate::boundary_delay::hold_next("stored_opening", "first_screen")
}

/// Cold start with stored source `stored` (the store open): the guide's
/// empty shell, and the last channel when it can start at once.
pub async fn begin(owner: &Rc<crate::Runtime>, stored: &StoredSource) {
    if owner.shown_source() != Some(stored.id) {
        super::source_changed(owner, Some(stored.id));
    }
    let shell = EpgSchedule::new(Vec::new(), GuideStore::default(), crate::time::now_unix());
    commit_schedule(owner, ScheduleUpdate::Catalog(Rc::new(shell)), || {});
    let last = owner.load_last_watched(Some(stored.id));
    resume(owner, stored.clone(), last).await;
}

/// Resolve the saved channel in All playlists before reading any guide pages.
pub(super) async fn resume_combined(owner: &Rc<crate::Runtime>, generation: u64) {
    if !crate::settings::flag(&owner.settings(), iptv_settings::keys::RESUME_LAST_CHANNEL) {
        return;
    }
    let Ok(Some(last)) = crate::commands::combined_resume(owner).await else {
        return;
    };
    let Some((id, key)) = iptv_guide::combined::split_key(&last.channel) else {
        return;
    };
    let id = SourceId(id);
    let last = LastWatched {
        channel: key.to_owned(),
        group: last.group,
    };
    if owner.browser_generation() != generation || !super::combined_includes(owner, id) {
        return;
    }
    if let Some(stored) = crate::library::load(owner, id)
        && resume(owner, stored, Some(last)).await
        && owner.browser_generation() == generation
    {
        owner.imports.resume.set(false);
    }
}

async fn resume(owner: &crate::Runtime, source: StoredSource, last: Option<LastWatched>) -> bool {
    let (done, wait) = futures_channel::oneshot::channel();
    owner.emit(crate::RuntimeEvent::EarlyResume {
        source: Box::new(source),
        last,
        done,
    });
    wait.await.unwrap_or(false)
}
