//! The shell applies a guide choice and presents its result.
use super::stored;
pub use crate::assign::{Applied, Choice, Current, current, guide_channels};
use iptv_library::SourceId;

/// Saves `choice` for channel `key` of `source` (the playlist on screen)
/// and applies it; `done` hears when it shows.
pub fn choose(
    owner: &std::rc::Rc<crate::Runtime>,
    source: SourceId,
    key: String,
    choice: Choice,
    done: impl FnOnce(Applied) + 'static,
) {
    let expected = match super::library::captured_incarnation(owner, source) {
        super::library::CapturedIncarnation::NoSnapshot => None,
        super::library::CapturedIncarnation::Present(inc) => Some(inc),
        super::library::CapturedIncarnation::Missing => {
            owner.spawn(async move { done(Applied::Failed) });
            return;
        }
    };
    choose_targeted(owner, source, expected, key, choice, done);
}

/// Saves `choice` for channel `key` of `source` only if its stored incarnation
/// still matches `expected` (captured when the chooser opened).
pub fn choose_if_current(
    owner: &std::rc::Rc<crate::Runtime>,
    source: SourceId,
    expected: &str,
    key: String,
    choice: Choice,
    done: impl FnOnce(Applied) + 'static,
) {
    choose_targeted(owner, source, Some(expected.to_owned()), key, choice, done);
}

fn choose_targeted(
    owner: &std::rc::Rc<crate::Runtime>,
    source: SourceId,
    expected: Option<String>,
    key: String,
    choice: Choice,
    done: impl FnOnce(Applied) + 'static,
) {
    if let Some(exp) = expected.as_deref()
        && !super::library::incarnation_matches(owner, source, exp)
    {
        owner.spawn(async move { done(Applied::Failed) });
        return;
    }
    // Work under way shows or stores the guide as it was matched before
    // this choice: it is replaced, whatever it is.
    let superseded = stored::supersede(owner, source);
    let generation = owner.imports.generation.with(std::cell::Cell::get);
    let saved = crate::assign::save(owner, source, expected.clone(), key, choice);
    owner.spawn({
        let owner = owner.clone();
        async move {
            // The choice is applied as soon as it is saved, in the order of the
            // store's writer: a guide action after this one (the guide data
            // deleted) then also shows after it. Nothing here waits for the
            // work the choice canceled, which may sit behind busy workers.
            let still_current = || {
                crate::stored::guide_edit_is_current(&owner, source, superseded.edit)
                    && expected
                        .as_deref()
                        .is_none_or(|exp| super::library::incarnation_matches(&owner, source, exp))
            };
            let applied = match saved.await {
                Err(error) => {
                    log::warn!("iptv data: could not save a channel's guide: {error}");
                    Applied::Failed
                }
                Ok(saved) => {
                    if let Some(imported) = saved.rebuilt
                        && still_current()
                    {
                        super::show(&owner, imported, generation, false).await;
                    }
                    if !saved.needs_refresh {
                        Applied::Now
                    } else if still_current()
                        && super::restart_update(
                            &owner,
                            source,
                            superseded.canceled.clone(),
                            |_| {},
                        )
                    {
                        // The download that applies the choice is an update of its
                        // own, which starts once the canceled work has unwound.
                        Applied::Downloading
                    } else {
                        Applied::Later
                    }
                }
            };
            // A check the choice stopped comes due again shortly, unless the
            // download answers for it.
            super::keep_interrupted_check(
                &owner,
                source,
                generation,
                crate::time::now_unix(),
                superseded.read,
            );
            log::info!("iptv data: a channel's guide was chosen ({applied:?})");
            done(applied);
            #[cfg(feature = "test-support")]
            crate::boundary_delay::wait_for_hold("store_results", "guide_assign_done").await;
        }
    });
}
