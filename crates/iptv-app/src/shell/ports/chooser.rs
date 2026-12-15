//! Live shell port for `ChooserStore`.

use std::rc::Rc;

use iptv_core::cast::{Receiver, Target};
use iptv_core::guide::Listing;
use iptv_presentation::i18n::Language;
use iptv_runtime::Runtime;
use iptv_runtime::model::SourceId;

use crate::stores::chooser::{ChooserPort, HistoryItem};
use crate::stores::ports::BoxFuture;

/// Live implementation of [`ChooserPort`] backed by an explicit [`Runtime`].
pub(crate) struct LiveChooserPort {
    runtime: Rc<Runtime>,
    score_privacy: Rc<dyn Fn() -> crate::kit::listing_labels::ScorePrivacy>,
}

impl LiveChooserPort {
    pub(crate) fn new(
        runtime: Rc<Runtime>,
        score_privacy: Rc<dyn Fn() -> crate::kit::listing_labels::ScorePrivacy>,
    ) -> Self {
        Self {
            runtime,
            score_privacy,
        }
    }
}

impl ChooserPort for LiveChooserPort {
    fn active_cast_receiver(&self) -> Option<Receiver> {
        match self.runtime.cast_target() {
            Some((Target::Network(current), _)) => Some(current),
            _ => None,
        }
    }

    fn history_entries(
        &self,
        playing: Option<usize>,
        now_minute: i32,
    ) -> (Vec<HistoryItem>, Option<usize>) {
        let schedule = self.runtime.schedule();
        let recent = self.runtime.recent_channels();
        let history = iptv_presentation::favorites::history(recent, playing);
        let privacy = (self.score_privacy)();
        let items = history
            .channels
            .iter()
            .map(|&ch| {
                let p = schedule.program_at(ch, now_minute);
                let mut item = HistoryItem {
                    name: schedule.channel_name(ch),
                    listing: schedule.listing(ch, p),
                    key: schedule.channel_key(ch).unwrap_or_default(),
                };
                if let Some(label) =
                    crate::kit::listing_labels::history_channel_label(&item.name, None, privacy)
                {
                    item.name = label;
                }
                if item.listing.is_some() && privacy.hides_history() {
                    item.listing = crate::kit::listing_labels::score_safe_listing(item.listing)
                        .or(Some(Listing::Gap));
                }
                item
            })
            .collect();
        (items, history.playing)
    }

    fn favorite_channel_of(&self, key: &str) -> Option<usize> {
        self.runtime.favorites_channel_of(key)
    }

    fn remove_missing_favorites(&self, keys: Vec<(SourceId, String)>) -> BoxFuture<()> {
        let removed = self.runtime.remove_missing_favorites(keys);
        Box::pin(async move {
            removed.await;
        })
    }

    fn leave_app(&self) {
        crate::shell::back::leave();
    }

    fn language(&self) -> &'static Language {
        crate::kit::i18n::language()
    }
}
