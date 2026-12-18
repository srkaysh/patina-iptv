//! Local playback inputs for the real chooser picker.

use std::{rc::Rc, time::Duration};

use nsh_core::prelude::Owner;

use crate::playback::{picker::Picker, player::Stream};
use crate::stores::{
    chooser::ChooserStore,
    media::{MediaHooks, MediaPort, MediaStore},
    player::PicturePickerPort,
    shared::SharedStore,
};

struct FakeClock;

impl MediaPort for FakeClock {
    fn now_ms(&self) -> u64 {
        0
    }

    fn schedule_timeout(&self, _: Duration, _: Box<dyn FnOnce()>) {}
}

struct FakeIdentity;

impl PicturePickerPort for FakeIdentity {
    fn channel_identity_json(&self, key: &str) -> Option<String> {
        Some(format!("picture:{key}"))
    }
}

pub(crate) fn fixture(
    parent: Option<(Owner, usize)>,
    chooser: ChooserStore,
    shared: SharedStore,
) -> (Picker, MediaStore, Stream) {
    let (store, player) = match parent {
        Some((parent, surface)) => {
            crate::root::player::build_secondary_player_store(parent, surface)
        }
        None => crate::root::player::build_player_store(),
    };
    let media = MediaStore::new(
        FakeClock,
        MediaHooks {
            cast_volume: Rc::new(|_| false),
            silenced: Rc::new(|| false),
            main_sound_on: Rc::new(|| {}),
            stop_playback: Rc::new(|| {}),
        },
    );
    let stream = player.main();
    let picker = Picker::new(
        stream,
        store.facts(),
        media,
        chooser,
        shared,
        Rc::new(FakeIdentity),
    );
    (picker, media, stream)
}
