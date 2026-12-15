use std::rc::Rc;

use iptv_core::cast::Receiver;
use iptv_presentation::i18n;
use iptv_runtime::model::SourceId;

use crate::stores::{
    chooser::{ChooserHooks, ChooserPort, HistoryItem},
    ports::BoxFuture,
};

/// A chooser with a fixed language and no runtime, host, or provider I/O.
#[derive(Default)]
pub(crate) struct FakeChooserPort {
    pub(crate) history: Vec<HistoryItem>,
    pub(crate) cleared: Rc<std::cell::Cell<bool>>,
    /// The catalog's channels by key.
    pub(crate) channels: Rc<std::cell::RefCell<std::collections::HashMap<String, usize>>>,
}

impl ChooserPort for FakeChooserPort {
    fn active_cast_receiver(&self) -> Option<Receiver> {
        None
    }

    fn history_entries(
        &self,
        playing: Option<usize>,
        _now_minute: i32,
    ) -> (Vec<HistoryItem>, Option<usize>) {
        if self.cleared.get() {
            return (Vec::new(), None);
        }
        let current = self
            .history
            .iter()
            .position(|item| playing.is_some() && self.favorite_channel_of(&item.key) == playing);
        (self.history.clone(), current)
    }

    fn favorite_channel_of(&self, key: &str) -> Option<usize> {
        self.channels.borrow().get(key).copied()
    }

    fn remove_missing_favorites(&self, _keys: Vec<(SourceId, String)>) -> BoxFuture<()> {
        Box::pin(async {})
    }

    fn leave_app(&self) {}

    fn language(&self) -> &'static i18n::Language {
        i18n::resolve("en", None)
    }
}

/// Defaults for window callbacks. Tests can replace the callbacks they exercise.
pub(crate) fn hooks() -> ChooserHooks {
    ChooserHooks {
        playing_channel: Rc::new(|| None),
        play_recent: Rc::new(|_| {}),
        guide_now: Rc::new(|| 0),
        channel_number: Rc::new(|_| None),
        observe_history: Rc::new(|| {}),
        cast_state: Rc::new(|_| false),
        cast_action: Rc::new(|_| {}),
        touch_zap: Rc::new(|| {}),
    }
}
