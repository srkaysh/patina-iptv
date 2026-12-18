//! The host's audio interruptions (#88): Android's `audio` player event
//! (the audio focus lost or back, the headphones' route gone) applied by
//! the core's policy (`iptv_core::interruption`) to every player whose sound
//! is on (#1199): the full-screen one, or multiview's tiles with sound on
//! (the others are muted; focus never moves the sound, #135). Desktop player windows get
//! no such event. It only pauses and resumes: a stream the viewer stopped stays
//! stopped, and resuming opens no stream.

use iptv_player_mpv::AudioChange;
use iptv_presentation::interruption::Response;
use nsh_core::prelude::*;
use std::cell::RefCell;
use std::rc::Rc;

/// The surfaces a pause answer paused, each with the stream it paused: the
/// resume answer starts only these, and only while the stream is still that
/// one, so a tile the viewer paused stays paused and a stream that
/// reconnected during the call is not restarted by it.
#[derive(Clone, Default)]
struct PausedHere(Rc<RefCell<Vec<(usize, u64)>>>);

/// A player whose sound is on: its surface, and multiview's tile on it
/// while the grid shows (its pause is the tile's own; otherwise
/// `ui.playback.paused`).
#[derive(Clone, Copy, PartialEq)]
struct Heard {
    surface: usize,
    tile: Option<usize>,
}

/// Every player whose sound is on (the sound owner's answer, asked per
/// surface): the full-screen one, or multiview's tiles. Desktop player
/// windows get no such event. With none on, the full-screen one stands for
/// them, as the policy needs a stream to follow.
fn heard(ui: nsh_core::prelude::Owner) -> Vec<Heard> {
    let open = crate::root::multiview::is_open(ui);
    let mut all: Vec<Heard> = (0..crate::playback::player::SURFACES)
        .filter(|&s| crate::root::player_windows::on_surface(ui, s).is_none())
        .filter(|&s| crate::playback::multiview::audible(ui, s))
        .map(|surface| Heard {
            surface,
            tile: if open {
                crate::root::multiview::tile_on(ui, surface)
            } else {
                None
            },
        })
        .collect();
    if all.is_empty() {
        // Nothing sounds (every tile off, or a silent detour tile): the
        // player on surface 0, by its own pause.
        all.push(Heard {
            surface: 0,
            tile: if open {
                crate::root::multiview::tile_on(ui, 0)
            } else {
                None
            },
        });
    }
    all
}

fn paused(ui: nsh_core::prelude::Owner, heard: Heard) -> bool {
    match heard.tile {
        Some(_) => crate::playback::multiview::paused(ui, heard.surface),
        None => crate::root::player::paused(ui),
    }
}

fn set_paused(owner: Owner, heard: Heard, paused: bool) {
    match heard.tile {
        Some(index) => crate::root::multiview::command(
            owner,
            crate::root::multiview::MultiviewCommand::SetTilePaused { index, paused },
        ),
        None => crate::root::player::command(
            owner,
            crate::root::player::PlayerCommand::SetPaused(paused),
        ),
    }
}

/// The policy's identity for what `heard` plays: its surface and its
/// stream's token (0: nothing open).
fn stream(owner: Owner, heard: Heard) -> u64 {
    let s = crate::root::player::player(owner).stream(heard.surface);
    if s.source.with(Option::is_none) {
        return 0;
    }
    ((heard.surface as u64) << 56) | (s.token.get() & ((1 << 56) - 1))
}

/// The policy's identity for what is heard: 1 while any heard player has a
/// stream open, 0 when none does. Each stream's own identity is kept per
/// player in [`PausedHere`], so one player turned off, gone or reconnected
/// during a call is skipped alone and the others still resume.
fn open_streams(owner: Owner, heard: &[Heard]) -> u64 {
    u64::from(heard.iter().any(|h| stream(owner, *h) != 0))
}

/// The host reported `change` on `surface`'s player. Every mounted player
/// reports the one host-wide change: surface 0's report is applied, to
/// every player whose sound is on (the first one is the policy's stream).
pub fn on_change(ui: nsh_core::prelude::Owner, surface: usize, change: AudioChange) {
    if surface != 0 {
        return;
    }
    untracked(|| {
        let all = heard(ui);
        let first = all[0];
        let id = open_streams(ui, &all);
        let playing = id != 0 && all.iter().any(|h| !paused(ui, *h));
        let response =
            crate::root::player::report_interruption(ui, change.interruption(), id, playing);
        log::info!(
            "iptv audio: {} on surface {} (and {} more) -> {response:?}",
            change.wire(),
            first.surface,
            all.len() - 1
        );
        let ours = ui.run(use_context::<PausedHere>);
        match response {
            Some(Response::Pause) => {
                let mut paused_here = Vec::new();
                for h in all {
                    if !paused(ui, h) {
                        paused_here.push((h.surface, stream(ui, h)));
                        set_paused(ui, h, true);
                    }
                }
                if let Some(ours) = ours {
                    *ours.0.borrow_mut() = paused_here;
                }
            }
            Some(Response::Resume) => {
                // Without the record (no binding yet) every one sounding.
                let only = ours.map(|o| std::mem::take(&mut *o.0.borrow_mut()));
                for h in all {
                    let same = |o: &Vec<(usize, u64)>| o.contains(&(h.surface, stream(ui, h)));
                    if only.as_ref().is_none_or(same) {
                        set_paused(ui, h, false);
                    }
                }
            }
            None => {}
        }
    });
}

/// The viewer acted on playback (played, paused, sought, zapped, chose
/// something, stopped): a call's pause is theirs now, and the audio focus
/// coming back leaves playback as it is. Called as each explicit action is
/// accepted, before any delayed work it starts.
pub fn viewer_acted(owner: Owner) {
    crate::root::player::command(owner, crate::root::player::PlayerCommand::ViewerActed);
}

/// Changes nobody reported (a tile's own pause, another stream, the heard
/// tile changing) hand playback back to the viewer too.
pub fn bind(ui: nsh_core::prelude::Owner) {
    ui.run(|| provide_context(PausedHere::default()));
    // Only a change of what is heard or its pause: not every grid move.
    let now = computed(move || {
        let all = heard(ui);
        (all.iter().all(|h| paused(ui, *h)), open_streams(ui, &all))
    });
    // A stream that changed since the call paused it (a reconnect, a retune,
    // even away and back) is the viewer's or the network's now: its player
    // leaves the record, and only that one is skipped when the call ends.
    effect(move || {
        let ids: Vec<(usize, u64)> = (0..crate::playback::player::SURFACES)
            .map(|surface| {
                let id = stream(
                    ui,
                    Heard {
                        surface,
                        tile: None,
                    },
                );
                (surface, id)
            })
            .collect();
        if let Some(ours) = ui.run(use_context::<PausedHere>) {
            ours.0.borrow_mut().retain(|kept| ids.contains(kept));
        }
    });
    effect(move || {
        let (paused, id) = now.get();
        crate::root::player::command(
            ui,
            crate::root::player::PlayerCommand::ObservedInterruption {
                paused,
                stream_id: id,
            },
        );
    });
}
