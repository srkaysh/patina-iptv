//! Multiview in the app: the play bar's or the control row's Multiview
//! turns the playing channel into the first tile and opens a searchable
//! group picker for the next one; each tile plays on its own player surface
//! (`player.rs`, `video.rs`; surface 0 is the full-screen player). The
//! state machine is `iptv_core::multiview`; this runs it, starts and stops
//! the surfaces its tiles name, mutes all but the heard one (which focus
//! never moves: the tile menu's or the pointer chrome's Listen to this
//! does, `listen.rs`; #135; unless `player.sound_follows_tile` is on,
//! which each step hands the core, #179), places the
//! tiles ([`tile_rect`]: the core's layout less a gap), and leaves to full
//! screen. `multiview_view.rs` draws it.
//!
//! Keys: the arrows, OK (the tile's menu), Long OK where keys report their
//! release (enlarge/reduce), Back. A pointer (desktop, tablet; never a TV)
//! shows the pointer chrome while it moves or after a tap, on the play
//! bar's timer (`ui.playback.play_bar`, which does not show itself in multiview, and
//! which keeps the chrome until the next tap while a screen reader runs): a
//! toolbar (Add screen, Exit multiview) and each tile's remove and
//! enlarge buttons. A long press on a tile enlarges or reduces it.
//!
//! The menu's Search and add opens the search screen over the grid to
//! pick (`search_view/pick.rs`), as Add screen opens `multiview_picker`;
//! Pause holds that tile's player alone (`video.rs`'s `paused`, and its
//! stall checks), and a pause made full screen on a detour stays with
//! the tile when the grid comes back.
//!
//! Full screen is a detour: the session waits (its other tiles keep
//! playing, hidden and muted) while that tile plays full screen with the
//! normal player panels and play bar; Back, or the play bar's / control
//! row's Multiview, brings the grid back as it was. The session ends when
//! the full-screen channel changes (a zap, the channel list, the guide,
//! the history), catch-up starts, or full screen is left; then only that
//! channel plays on.
//!
//! Limits: the tiles the device and its window hold ([`tiles`]) and the
//! playlist's streams at once (Settings, #482: a number, or Automatic, the
//! provider's reported allowance, else 2), counted as the runtime admits
//! streams, recordings and a cast included. A stream past it is not
//! added: the warning says so and points to the setting. A window or a
//! device that no longer offers multiview collapses the session
//! (`lifecycle::collapse`).

mod lifecycle;
mod pointer;

use crate::kit::tune_ticket::TuneGroup;
use iptv_core::multiview::MAX_SURFACES;
use iptv_nav::Action;
use iptv_presentation::capabilities::{Availability, Device, MultiviewOffer};
use iptv_presentation::multiview::{Key, Limits, Outcome};
use iptv_runtime::model::LiveViewingCapacity;
use nsh_core::prelude::*;

use crate::Playback;
use crate::root::multiview::{MultiviewCommand, MultiviewStep, State};

pub use lifecycle::{bind, follow};
pub use pointer::{
    add, choose, chrome_shows, dismiss, exit, listen, long_press, remove, tap, toggle_enlarge,
};

/// How multiview is offered in `ui`'s window now (reactive): the device's
/// signals, whether the window is wider than tall, and the streams the
/// shown source's account allows (#279).
pub fn offer(ui: nsh_core::prelude::Owner) -> MultiviewOffer {
    offer_on(ui, crate::wiring::device::current())
}

/// [`offer`] on `device`'s signals.
pub fn offer_on(ui: nsh_core::prelude::Owner, device: Device) -> MultiviewOffer {
    let w = crate::kit::viewport::size();
    iptv_presentation::capabilities::multiview_offer(
        device,
        w.width.0 > w.height.0,
        account_streams(ui),
        crate::wiring::capture_limits::now().metered,
    )
}

/// The streams at once the playing channel's playlist allows
/// ([`streams_for`]).
fn account_streams(ui: nsh_core::prelude::Owner) -> Option<u32> {
    // Follows Settings' streams at once and the provider's report.
    crate::root::shared::settings_version(ui);
    let chosen = crate::wiring::settings::get().int(
        iptv_settings::keys::PLAYLISTS_MAX_CONNECTIONS,
        &iptv_settings::Target::Global,
    );
    let reported = crate::root::shared::account_streams(ui).filter(|n| *n > 0);
    if chosen > 0 {
        // A number caps every playlist; a provider's lower allowance still
        // holds, as admission keeps it.
        let chosen = chosen.clamp(1, 20) as u32;
        return Some(reported.map_or(chosen, |reported| reported.min(chosen)));
    }
    reported.or_else(|| streams_for(crate::root::player::playing(ui)?))
}

/// The streams at once `channel`'s playlist allows now (#482): Settings'
/// number, or with Automatic its provider's reported allowance, else 2;
/// the count admission uses.
fn streams_for(channel: usize) -> Option<u32> {
    let owner = crate::wiring::runtime_owner::runtime();
    let key = crate::wiring::runtime_owner::schedule().channel_key(channel)?;
    let (source, _) = crate::wiring::data::combined::owner(&owner, &key)?;
    Some(owner.streams_at_once(source))
}

/// Whether multiview can open (or, on a detour, its grid come back) now.
/// A session already open is not refused for a reason that disables it
/// (the account's limit): its streams were admitted.
pub fn availability(ui: nsh_core::prelude::Owner) -> Availability {
    if super::player::cast_playback(ui).blocks_multiview_offer() {
        return Availability::Unavailable(iptv_presentation::capabilities::Reason::Casting);
    }
    let mut offer = offer(ui);
    if let MultiviewOffer::Disabled(_) = offer
        && session(ui)
    {
        offer = MultiviewOffer::Tiles(crate::wiring::device::host().decoder_slots());
    }
    iptv_presentation::capabilities::multiview(
        offer,
        crate::root::player::surface(ui) == Some(0),
        crate::root::player::playing(ui).is_some(),
        // Player windows leave multiview the other surfaces (`open`); with
        // every one taken there is no second tile.
        window_surfaces(ui).len() >= MAX_SURFACES - 1,
    )
}

/// The surfaces the open player windows hold (their own, playing or not).
fn window_surfaces(owner: Owner) -> Vec<usize> {
    crate::root::player_windows::sessions(owner)
        .into_iter()
        .map(|s| s.surface)
        .collect()
}

/// The tiles multiview opens with now: a phone's, a tablet's and a TV's
/// two, a desktop's four, never more than the device decodes at once
/// (`crate::playback::multiview::offer`). Reactive, as it follows the
/// device's signals: a session collapses when its admitted decoder budget
/// shrinks or the window no longer holds it
/// (`lifecycle::collapse`).
pub fn tiles(ui: nsh_core::prelude::Owner) -> usize {
    match crate::playback::multiview::offer(ui) {
        MultiviewOffer::Tiles(tiles) => tiles,
        _ => 1,
    }
}

/// Space around each tile, px (twice this between two).
const GAP: f32 = 3.0;

/// How long the key hint stays.
const HINT_MS: u64 = 5_000;

/// The streams the shown source's account allows at once, if known: the
/// failure card names it when the provider refuses a stream.
pub fn account_limit() -> Option<u32> {
    crate::wiring::runtime_owner::runtime().account_limit()
}

/// A multiview session exists (its grid shows, or it waits for a detour).
pub fn session(owner: Owner) -> bool {
    crate::root::multiview::session(owner)
}

/// The grid shows (a session, not on a detour): it owns the keys and taps.
pub fn is_open(owner: Owner) -> bool {
    crate::root::multiview::is_open(owner)
}

/// A tile plays full screen while the grid waits.
pub fn detour(owner: Owner) -> bool {
    crate::root::multiview::detour(owner)
}

/// The channel list picks for multiview.
pub fn picking(owner: Owner) -> bool {
    crate::root::multiview::picking(owner)
}

/// Where the channel list starts while picking: the active tile's channel.
pub fn pick_from(owner: Owner) -> Option<usize> {
    crate::root::multiview::pick_from(owner)
}

/// Whether `surface` is heard: the heard tile's (on a detour surface 0,
/// the one watched full screen), a desktop player window that took the
/// sound, or else the full-screen one.
pub fn audible(ui: nsh_core::prelude::Owner, surface: usize) -> bool {
    if let Some(audible) = crate::root::player_windows::audible(ui) {
        return crate::root::player_windows::on_surface(ui, surface)
            .is_some_and(|s| s.id == audible);
    }
    match crate::root::multiview::audible_surface(ui) {
        None => surface == 0,
        Some(heard) => heard == surface,
    }
}

/// Surfaces 1–3 exist while a tile plays on them (on a detour too: hidden).
pub fn mounted(owner: Owner, surface: usize) -> bool {
    surface > 0 && crate::root::multiview::tile_on(owner, surface).is_some()
}

/// Tile `index`'s rectangle (px) in the window.
pub fn tile_rect(owner: Owner, index: usize) -> Option<(f32, f32, f32, f32)> {
    let layout = crate::root::multiview::layout_for(owner, index)?;
    let w = crate::kit::viewport::size();
    let (width, height) = (w.width.0, w.height.0);
    let r = layout.rect(index, width / height.max(1.0));
    Some((
        r.x * width + GAP,
        r.y * height + GAP,
        (r.w * width - 2.0 * GAP).max(0.0),
        (r.h * height - 2.0 * GAP).max(0.0),
    ))
}

/// Where `surface` shows while the grid is open; `None` without a tile.
pub fn surface_rect(owner: Owner, surface: usize) -> Option<(f32, f32, f32, f32)> {
    let tile = crate::root::multiview::tile_on(owner, surface)?;
    tile_rect(owner, tile)
}

/// Preflights a secondary surface for the selected Sports airing. The runtime
/// still has to admit viewing and prepare the exact airing on this surface.
pub(crate) fn sports_surface(ui: Owner, channel: usize) -> Option<usize> {
    sports_state(ui)?
        .verified_surface(&channel)
        .filter(|&surface| surface > 0)
}

/// Installs an admitted Sports tile without starting any player. Verify that the
/// preflight surface is still free after the runtime's asynchronous preparation.
pub(crate) fn commit_sports_tile(ui: Owner, channel: usize, surface: usize) -> bool {
    let Some(mut state) = sports_state(ui) else {
        return false;
    };
    if surface == 0 || state.add_verified(channel) != Some(surface) {
        return false;
    }
    batch(|| {
        if !crate::root::multiview::commit_sports_state(ui, state) {
            return false;
        }
        crate::root::player::command(ui, crate::root::player::PlayerCommand::SetPaused(false));
        crate::root::panels::command(ui, crate::root::panels::PanelCommand::Hide);
        crate::root::play_bar::hide(ui);
        crate::root::chrome::apply(
            ui,
            crate::root::chrome::ChromeCommand::ApplyMode(
                crate::kit::mode::Action::EnterFullscreen,
            ),
        );
        true
    })
}

fn sports_state(ui: Owner) -> Option<State> {
    if !ui.is_live()
        || crate::root::player::surface(ui) != Some(0)
        || crate::root::player::playback(ui) != Playback::Live
    {
        return None;
    }
    let player = crate::root::player::try_player(ui)?;
    let main = player.main();
    if super::player::cast_playback(ui).restriction().is_some()
        || player.vod.with(Option::is_some)
        || player.recorded.with(Option::is_some)
        || !main.native_published()
        || !main.health.with(|health| {
            matches!(
                health.phase(),
                iptv_presentation::playback_health::Phase::Playing
            )
        })
    {
        return None;
    }
    let current = crate::root::player::playing(ui)?;
    let area = ui.run(crate::kit::viewport::size);
    // The prospective tile can belong to a different account in Combined.
    // Apply device constraints here and leave source limits to final admission.
    let MultiviewOffer::Tiles(decoders) = iptv_presentation::capabilities::multiview_offer(
        ui.run(crate::wiring::device::current),
        area.width.0 > area.height.0,
        None,
        crate::wiring::capture_limits::now().metered,
    ) else {
        return None;
    };
    let windows = window_surfaces(ui);
    if let Some(state) = crate::root::multiview::state(ui) {
        if state.limits().decoders > decoders
            || state
                .tile_on(0)
                .is_none_or(|at| state.tiles()[at].channel != current)
        {
            return None;
        }
        return Some(state.beside(windows));
    }

    let mut state = State::open(
        current,
        Limits {
            decoders,
            connections: account_streams(ui),
        },
    )
    .beside(windows);
    state.set_paused(0, crate::root::player::paused(ui));
    Some(state)
}

/// The play bar's or the control row's Multiview: the playing channel
/// becomes the first tile (live), and adding the next one starts at once.
/// On a detour it goes back to the grid.
pub fn open(ui: nsh_core::prelude::Owner) {
    if let Some(reason) = untracked(|| crate::playback::multiview::availability(ui)).reason() {
        crate::kit::toast::notify(crate::wiring::capabilities::reason(reason));
        return;
    }
    if untracked(|| detour(ui)) {
        resume(ui);
        return;
    }
    let play = crate::root::player::surface_play_untracked(ui);
    let Some(channel) = play.channel() else {
        return;
    };
    if untracked(|| session(ui)) {
        return;
    }
    if play.playback() != Playback::Live {
        crate::playback::tune_entry::tune_channel(ui, channel, Playback::Live, TuneGroup::Continue);
    }
    crate::root::player::command(ui, crate::root::player::PlayerCommand::SetPaused(false));
    crate::root::panels::command(ui, crate::root::panels::PanelCommand::Hide);
    lifecycle::dismiss_picker(ui, true);
    let limits = Limits {
        decoders: untracked(|| tiles(ui)),
        // The limit multiview is offered by (`account_streams`).
        connections: untracked(|| account_streams(ui)).or_else(|| streams_for(channel)),
    };
    log::info!(
        "iptv multiview: open (device {} streams, account {:?})",
        limits.decoders,
        limits.connections
    );
    // Beside the player windows: tiles never take their surfaces, and no
    // window opens while the session lasts (`player_windows::can_open`).
    let windows = untracked(|| window_surfaces(ui));
    crate::root::multiview::command(
        ui,
        MultiviewCommand::Open {
            channel,
            limits,
            windows,
        },
    );
    apply_step(ui, MultiviewStep::Add);
}

/// Ends the session at once (another playlist, stop, sleep): the other
/// surfaces stop. Surface 0 is the caller's.
pub fn close(ui: nsh_core::prelude::Owner) {
    if !untracked(|| session(ui)) {
        return;
    }
    log::info!("iptv multiview: closed");
    end(ui);
}

fn end(ui: nsh_core::prelude::Owner) {
    if untracked(|| picking(ui)) {
        lifecycle::dismiss_picker(ui, true);
    }
    #[cfg(test)]
    lifecycle::observe_end(ui);
    // Only the tiles' surfaces: the player windows' play on.
    let tiles = crate::root::multiview::tile_surfaces_untracked(ui);
    for surface in tiles.into_iter().filter(|s| *s != 0) {
        crate::playback::player::stop_surface(ui, surface);
    }
    #[cfg(test)]
    lifecycle::observe_end(ui);
    crate::root::multiview::command(ui, MultiviewCommand::Clear);
    #[cfg(test)]
    lifecycle::observe_end(ui);
}

/// The remote while the grid owns it (`input.rs`).
pub fn key(ui: nsh_core::prelude::Owner, action: Action) {
    let key = match action {
        Action::MoveUp => Key::Up,
        Action::MoveDown => Key::Down,
        Action::MoveLeft => Key::Left,
        Action::MoveRight => Key::Right,
        Action::Select => Key::Ok,
        Action::ToggleEnlarge => Key::LongOk,
        Action::ShowMenu => Key::Menu,
        Action::Back => Key::Back,
        Action::Stop => return crate::playback::player_keys::stop_playback(ui),
        _ => return,
    };
    let area = untracked(crate::kit::viewport::size);
    let aspect = area.width.0 / area.height.0.max(1.0);
    apply_step(ui, MultiviewStep::Key { aspect, key });
}

/// Back (`lib.rs`): closes a dialog, else leaves to the active tile.
pub fn back(ui: nsh_core::prelude::Owner) -> bool {
    apply_step(ui, MultiviewStep::Back);
    true
}

/// Back on a detour: the grid again, as it was; paused full screen, its
/// tile stays paused (the grid's pause is the tile's own).
pub fn resume(ui: nsh_core::prelude::Owner) -> bool {
    log::info!("iptv multiview: back to the grid");
    crate::root::panels::command(ui, crate::root::panels::PanelCommand::Hide);
    let paused = crate::root::player::paused_untracked(ui);
    crate::root::player::command(ui, crate::root::player::PlayerCommand::SetPaused(false));
    crate::root::multiview::command(ui, MultiviewCommand::Resume { paused });
    true
}

/// Whether the tile on `surface` is paused (the menu's Pause: that player
/// alone holds).
pub fn paused(ui: nsh_core::prelude::Owner, surface: usize) -> bool {
    if let Some(paused) = crate::root::player_windows::on_surface(ui, surface).map(|s| s.paused) {
        return paused;
    }
    crate::root::multiview::tile_paused(ui, surface)
}

/// Whether the picker can close after choosing this channel for multiview.
pub fn picked(ui: Owner, channel: usize) -> bool {
    let Some(pick) = crate::root::multiview::begin_pick(ui, channel) else {
        return false;
    };
    if !crate::playback::player::allow_guide_channel(channel) {
        return false;
    }
    let owner = crate::wiring::runtime_owner::runtime();
    let mut exceeded = None;
    if !pick.already_open
        && let Some(choice) = iptv_guide::combined::capture_live(&*owner.schedule(), channel)
        && let Some((source, key)) = crate::wiring::data::combined::owner(&owner, &choice.key)
    {
        match owner.live_viewing_capacity(pick.replacing, source, &key) {
            LiveViewingCapacity::Available => {}
            LiveViewingCapacity::Full => exceeded = Some(owner.streams_at_once(source)),
            LiveViewingCapacity::Closing => {
                // Keep the picker open so Back and another choice can cancel this pick.
                let wait = owner.wait_for_live_viewing_capacity(pick.replacing, source, key);
                crate::wiring::tasks::spawn_in_app(async move {
                    wait.await;
                    if !ui.is_live() || pick.cancel.is_canceled() {
                        return;
                    }
                    ui.run(|| {
                        if let Some(channel) =
                            iptv_guide::combined::resolve_live(&*owner.schedule(), &choice)
                            && crate::playback::player::allow_guide_channel(channel)
                        {
                            let exceeded =
                                crate::wiring::data::combined::owner(&owner, &choice.key)
                                    .filter(|(source, key)| {
                                        !owner.live_viewing_fits(pick.replacing, *source, key)
                                    })
                                    .map(|(source, _)| owner.streams_at_once(source));
                            apply_pick(ui, channel, exceeded);
                        }
                        lifecycle::dismiss_picker(ui, true);
                    });
                });
                return false;
            }
        }
    }
    apply_pick(ui, channel, exceeded);
    true
}

// A PIN or capacity refusal rolls the tile back synchronously. Avoid
// briefly unpausing the previous stream before that rollback.
fn apply_pick(ui: Owner, channel: usize, exceeded: Option<u32>) {
    batch(|| apply_step(ui, MultiviewStep::Picked { channel, exceeded }));
}

/// The channel list (or the search screen picking for multiview) closed,
/// with or without a choice.
pub fn list_closed(owner: Owner) {
    crate::root::multiview::command(owner, MultiviewCommand::CancelPick);
}

/// Runs a step, starts and stops the surfaces whose channel changed, and
/// does what the step asks.
fn apply_step(ui: nsh_core::prelude::Owner, step: MultiviewStep) {
    let picked = matches!(step, MultiviewStep::Picked { .. });
    let failed =
        std::array::from_fn(|surface| crate::playback::player::surface_failed(ui, surface));
    // Read at each step, so a change in the settings applies at the next
    // focus move, also in a session already open.
    // Not offered on a phone: there a stored value is kept, unused.
    let follows = crate::wiring::settings::flag(iptv_settings::keys::SOUND_FOLLOWS_TILE)
        && iptv_presentation::capabilities::sound_follows_tile(untracked(
            crate::wiring::device::host,
        ));
    let elsewhere = crate::root::player_windows::audible_untracked(ui).is_some();
    let Some(result) = crate::root::multiview::step(ui, follows, elsewhere, failed, step) else {
        return;
    };
    // Listen to this on a tile (its menu's, its pointer button): the sound
    // is the tiles' again, not a player window's beside multiview (#459).
    if result.listened && crate::root::player_windows::audible_untracked(ui).is_some() {
        crate::root::player_windows::command(
            ui,
            crate::root::player_windows::WindowCommand::ListenToMain,
        );
    }
    for surface in 0..MAX_SURFACES {
        if result.before[surface] == result.after[surface] {
            continue;
        }
        match result.after[surface] {
            Some(channel) => {
                log::info!("iptv multiview: surface {surface} plays {channel}");
                if picked && surface == 0 {
                    crate::root::multiview::pick_main_tile(ui, result.before[0], channel);
                } else {
                    crate::root::live_tune::tune_surface(
                        ui,
                        crate::root::live_tune::Destination::Tile(surface),
                        channel,
                        None,
                    );
                }
            }
            None => {
                log::info!("iptv multiview: surface {surface} stops");
                crate::playback::player::stop_surface(ui, surface);
            }
        }
    }
    match result.outcome {
        Outcome::Stay => {}
        Outcome::PickChannel => {
            crate::root::play_bar::hide(ui);
            crate::root::multiview::open_picker(ui);
        }
        Outcome::SearchChannel => {
            crate::root::play_bar::hide(ui);
            crate::root::search::open_to_pick(ui);
        }
        Outcome::Retry(surface) => {
            crate::playback::player::retry_surface(ui, surface, Default::default(), None)
        }
        Outcome::FullScreen => {
            log::info!("iptv multiview: a tile full screen, the grid waits");
            if crate::root::chrome::keys_shown(ui) {
                crate::root::panels::show_playing(ui);
            }
        }
        Outcome::Leave { channel, surface } => leave(ui, channel, surface),
    }
}

/// Leaves multiview: `channel` (on `surface`) plays full screen on
/// surface 0, the other surfaces stop.
fn leave(ui: nsh_core::prelude::Owner, channel: usize, surface: usize) {
    log::info!("iptv multiview: leaving to surface {surface}");
    // The stream surface 0 keeps takes its tile's pause (a call's or
    // unplugged headphones' included: the interruption policy still owns
    // it, as the same stream's pause).
    let kept = surface == 0 && crate::root::player::playing_untracked(ui) == Some(channel);
    // Set before the session ends, so the pause never lapses between.
    let paused = kept && paused(ui, 0);
    if kept && paused != crate::root::player::paused_untracked(ui) {
        crate::root::player::command(ui, crate::root::player::PlayerCommand::SetPaused(paused));
    }
    end(ui);
    if surface != 0 || crate::root::player::playing_untracked(ui) != Some(channel) {
        crate::guide::lists::show_channel(ui, channel);
        crate::playback::tune_entry::tune_channel(ui, channel, Playback::Live, TuneGroup::Current);
    }
    if crate::root::chrome::keys_shown(ui) {
        crate::root::panels::present_started(ui, crate::root::panels::Started::InPlace);
    }
}
