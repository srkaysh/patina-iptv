//! The stored value of what one player surface plays (step C2), and the
//! narrow reads over it.
//!
//! One signal per surface replaces the playing channel row and the live or
//! catch-up mode that used to be two signals (surface 0's in the window's
//! player store, the others' in the stream). A read that followed only the
//! row, or only the mode, reads a memo of it, so it reruns exactly when that
//! input changes, as it did when the inputs were separate signals. Data only:
//! no owner, no knowledge of who writes.

use iptv_presentation::playback::surface::{Playback, SurfacePlay};
use nsh_core::prelude::*;

/// What a surface plays, stored once, with the reads that must stay narrow.
#[derive(Clone, Copy)]
pub(crate) struct PlaySignal {
    value: Signal<SurfacePlay>,
    row: Memo<Option<usize>>,
    mode: Memo<Playback>,
}

impl PlaySignal {
    pub(crate) fn new() -> Self {
        let value = signal(SurfacePlay::nothing());
        Self {
            value,
            row: computed(move || value.get().channel()),
            mode: computed(move || value.get().playback()),
        }
    }

    #[cfg(test)]
    pub(crate) fn playing(row: usize) -> Self {
        let play = Self::new();
        play.set_row(Some(row));
        play
    }

    /// The whole value (tracks the row and the mode).
    pub(crate) fn get(self) -> SurfacePlay {
        self.value.get()
    }

    pub(crate) fn get_untracked(self) -> SurfacePlay {
        self.value.get_untracked()
    }

    /// The playing channel row (tracks only the row).
    pub(crate) fn row(self) -> Option<usize> {
        self.row.get()
    }

    pub(crate) fn row_untracked(self) -> Option<usize> {
        self.row.get_untracked()
    }

    /// Live or catch-up (tracks only the mode).
    pub(crate) fn mode(self) -> Playback {
        self.mode.get()
    }

    pub(crate) fn mode_untracked(self) -> Playback {
        self.mode.get_untracked()
    }

    /// Writes the row and the mode together: one notification, never a mode
    /// beside the previous row.
    pub(crate) fn show(self, row: Option<usize>, mode: Playback) {
        self.value.set(
            self.value
                .get_untracked()
                .with_channel(row)
                .with_playback(mode),
        );
    }

    /// Writes the row. An equal value notifies nobody (`Signal::set`), as the
    /// row's own signal did.
    pub(crate) fn set_row(self, row: Option<usize>) {
        self.value.set(self.value.get_untracked().with_channel(row));
    }

    /// Writes the mode; an equal value notifies nobody.
    pub(crate) fn set_mode(self, mode: Playback) {
        self.value
            .set(self.value.get_untracked().with_playback(mode));
    }
}
