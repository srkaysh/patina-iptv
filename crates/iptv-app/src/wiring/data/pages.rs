use crate::Playback;
use crate::guide::home_window;
use nsh_core::prelude::*;
use std::cell::RefCell;
use std::collections::BTreeSet;

thread_local! {
    /// The windows (by player surface) whose guide is away from now. Older
    /// days go only once none is: a player window's guide scrolled into an
    /// older day keeps it while the main window's returns to now (#459).
    static AWAY: RefCell<BTreeSet<usize>> = const { RefCell::new(BTreeSet::new()) };
}

/// The main window: keeps the archive playing's day held, and drops the
/// other pages once every window's guide is back at now.
pub fn bind(ui: nsh_core::prelude::Owner) {
    effect(move || {
        crate::root::shared::data_version(ui);
        let archive = match (
            crate::root::player::playing(ui),
            crate::root::player::playback(ui),
        ) {
            (Some(channel), Playback::CatchUp { start, window, .. }) => {
                Some((channel, start, window))
            }
            _ => None,
        };
        untracked(|| {
            let schedule = crate::wiring::runtime_owner::schedule();
            iptv_runtime::data::pages::pin_archive(
                &crate::wiring::runtime_owner::runtime(),
                archive.map(|(channel, minute, window)| {
                    (
                        channel,
                        window.map_or_else(
                            || iptv_core::guide::unix_of(&*schedule, minute),
                            |w| w.start,
                        ),
                    )
                }),
            );
        });
    });
    if let Some(surface) = crate::root::player::surface(ui) {
        bind_window(ui, surface);
    }
}

/// The guide of the window on `surface` (the main window's, or a player
/// window's own): while it shows another time than now, the older days
/// stay.
pub fn bind_window(owner: Owner, surface: usize) {
    effect(move || {
        crate::root::shared::data_version(owner);
        let focus = crate::root::guide::focus(owner);
        let home = focus.window == home_window(focus.now);
        untracked(|| set_away(surface, !home));
    });
    // A player window closing while away no longer holds them. The main
    // window goes with the app (and its runtime): it only forgets itself.
    cleanup(move || {
        if surface == 0 {
            AWAY.with(|set| set.borrow_mut().remove(&surface));
        } else {
            set_away(surface, false);
        }
    });
}

fn set_away(surface: usize, away: bool) {
    let evict = AWAY.with(|set| {
        let mut set = set.borrow_mut();
        if away {
            set.insert(surface);
            false
        } else {
            set.remove(&surface) && set.is_empty()
        }
    });
    if evict {
        iptv_runtime::data::pages::evict(&crate::wiring::runtime_owner::runtime());
    }
}

pub use iptv_runtime::data::pages::{ready, wait_for_page, want};
