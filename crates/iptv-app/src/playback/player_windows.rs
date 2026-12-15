//! Desktop player windows ("Open in new window"): each one is a Patina window
//! of its own, with its own guide over its own auxiliary player, independent of
//! the main window's navigation and the multiview layout. Its guide is live TV
//! only; Stop leaves it open on its guide, and only closing it (its ✕, or its
//! compact presentation's ✕) ends its session.
use std::rc::Rc;

use crate::kit::i18n::tr;
use crate::kit::overlay::Overlay;
use iptv_presentation::playback_windows::SessionId;
use nsh_core::desktop::{WindowMode, WindowState};
use nsh_core::element::desktop::WindowRef;
use nsh_core::prelude::*;

pub fn mounted(owner: Owner, surface: usize) -> bool {
    crate::host::PLAYER_POPUPS && crate::root::player_windows::on_surface(owner, surface).is_some()
}

thread_local! {
    /// The main window's presentation (`bind`): its multiview session is
    /// the one player windows must not open beside, from whichever window
    /// asks (a player window's own multiview state is always empty).
    static MAIN: std::cell::Cell<Option<Owner>> = const { std::cell::Cell::new(None) };
}

/// A multiview session is open in the main window: its tiles hold the
/// surfaces the player windows left free, so no window opens (#459).
fn multiview_open(owner: Owner) -> bool {
    crate::root::multiview::session(owner)
        || MAIN.get().is_some_and(crate::root::multiview::session)
}

pub fn can_open(owner: Owner, channel: usize) -> bool {
    if crate::root::player::surface(owner) != Some(0)
        || !crate::host::PLAYER_POPUPS
        || multiview_open(owner)
    {
        return false;
    }
    let Some(key) = crate::wiring::runtime_owner::schedule().channel_key(channel) else {
        return false;
    };
    // A window playing it already: opening it finds that window.
    if crate::root::player_windows::is_playing_channel(owner, &key) {
        return true;
    }
    let windows = crate::root::player_windows::session_count(owner);
    // Every window holds a surface; only the playing ones hold a stream.
    windows < crate::playback::player::SURFACES - 1 && live_stream_fits(None, channel)
}

/// Whether one more stream of `channel` (on a new surface, or `replacing`
/// a surface's own) fits the playlist's streams at once now, counted as the
/// runtime admits it: the main player, the other windows, recordings and a
/// cast, a channel already playing sharing its connection.
fn live_stream_fits(replacing: Option<usize>, channel: usize) -> bool {
    let owner = crate::wiring::runtime_owner::runtime();
    crate::wiring::runtime_owner::schedule()
        .channel_key(channel)
        .and_then(|key| crate::wiring::data::combined::owner(&owner, &key))
        .is_none_or(|(source, key)| owner.live_viewing_fits(replacing, source, &key))
}

/// Whether New window can open another window now: on the desktops with
/// player windows, outside multiview, while a player surface is free. The
/// new window plays nothing, so no connection is needed.
pub fn can_open_window(owner: Owner) -> bool {
    crate::host::PLAYER_POPUPS
        && !multiview_open(owner)
        && crate::root::player_windows::session_count(owner) < crate::playback::player::SURFACES - 1
}

thread_local! {
    /// The player window the viewer is in (its surface and presentation),
    /// while one has the focus: what the macOS File menu's New window,
    /// one menu for the whole app, opens from.
    static FOCUSED: std::cell::Cell<Option<(usize, Owner)>> =
        const { std::cell::Cell::new(None) };
    /// The open player windows, and the window the next one opens from.
    static WINDOWS: std::cell::RefCell<Windows> = Default::default();
}

#[derive(Default)]
struct Windows {
    /// By surface (the main window is `navigation::with_window`'s).
    open: std::collections::HashMap<usize, WindowRef>,
    /// The window the next player window opens from, as it was then.
    opened_from: Option<WindowState>,
}

/// Keeps the state of the window on `surface`, which a player window about
/// to open takes its size and display from.
fn opening_from(surface: usize) {
    let state = untracked(|| {
        if surface == 0 {
            crate::wiring::navigation::with_window(WindowRef::state).flatten()
        } else {
            WINDOWS.with(|w| w.borrow().open.get(&surface).and_then(WindowRef::state))
        }
    });
    WINDOWS.with(|w| w.borrow_mut().opened_from = state);
}

/// New window from the window the viewer is in: the focused player
/// window, else the main window (`owner`).
pub fn open_window_from_focused(owner: Owner) {
    let owner = FOCUSED.get().map_or(owner, |(_, owner)| owner);
    open_window(owner);
}

/// New window (the play bar's, Ctrl+N or the macOS File menu's): another
/// window on its own guide, focused on the channel this window plays (else
/// the one its guide focuses), playing nothing until the viewer picks one.
pub fn open_window(owner: Owner) {
    let Some(surface) = crate::root::player::surface(owner) else {
        return;
    };
    // A compact window takes only the transport keys and Back: its shortcut
    // and the macOS menu open nothing from it.
    if untracked(|| crate::playback::pip::in_window(owner)) {
        return;
    }
    // The main window hidden by closing it (#475): New window brings it
    // back rather than opening another player window.
    if crate::host::PLAYER_POPUPS && crate::wiring::navigation::main_hidden() {
        crate::wiring::navigation::show_main();
        return;
    }
    if untracked(|| !can_open_window(owner)) {
        return;
    }
    // From the list on screen: a key settled an owed groups column step
    // already (Ctrl+N); the macOS menu drops it.
    crate::guide::lists::forgo_preview(owner);
    // The channel this window plays, else its guide's focused one, else
    // its list's first, else the catalog's first one shown (an empty group
    // shown): the new window's guide opens in that channel's own group
    // (`player_content`), never on an empty one.
    let schedule = crate::wiring::runtime_owner::schedule();
    let channel = crate::root::player::playing_untracked(owner).or_else(|| {
        let row = crate::root::guide::focus_channel_untracked(owner);
        let view = untracked(|| crate::guide::lists::view(owner));
        view.channel(row)
            .or_else(|| view.channel(0))
            .or_else(|| (0..schedule.channel_count()).find(|&ch| !schedule.channel_hidden(ch)))
    });
    let Some(key) = channel.and_then(|ch| schedule.channel_key(ch)) else {
        return;
    };
    opening_from(surface);
    crate::root::player_windows::command(
        owner,
        crate::root::player_windows::WindowCommand::OpenIdle(key),
    );
}

pub fn open(ui: nsh_core::prelude::Owner, channel: usize) {
    open_with_grant(ui, channel, None);
}

/// A pending approval still needs its own window. The menu also checks
/// provider capacity, but only runtime admission can reserve a stream and
/// report a connection lost to another viewer or recording during the PIN.
pub(crate) fn new_window_key(ui: Owner, channel: usize) -> Option<String> {
    if crate::root::player::surface(ui) != Some(0) || !untracked(|| can_open_window(ui)) {
        return None;
    }
    let key = crate::wiring::runtime_owner::schedule().channel_key(channel)?;
    (!crate::root::player_windows::is_playing_channel_untracked(ui, &key)).then_some(key)
}

pub(crate) fn open_with_grant(
    ui: Owner,
    channel: usize,
    grant: Option<iptv_runtime::parental::VerifiedGrant>,
) {
    let Some(key) = new_window_key(ui, channel) else {
        return;
    };
    opening_from(0);
    crate::root::player_windows::admit_auxiliary(ui, key, |surface| {
        crate::playback::player::start_surface_with_grant(ui, surface, channel, grant)
    });
}

fn follow_clock(
    parent_now: impl Fn() -> i32 + 'static,
    tick_local: impl Fn(i32, iptv_presentation::lists::ListView) + 'static,
    view: impl Fn() -> iptv_presentation::lists::ListView + 'static,
) {
    let now = computed(parent_now);
    effect(move || {
        let now = now.get();
        untracked(|| {
            tick_local(now, view());
        });
    });
}

fn follow_lists(local: nsh_core::prelude::Owner) {
    let catalog = std::cell::RefCell::new(crate::wiring::runtime_owner::schedule());
    effect(move || {
        crate::root::shared::data_version(local);
        crate::root::shared::list_version(local);
        untracked(|| {
            let next = crate::wiring::runtime_owner::schedule();
            let previous = catalog.replace(next.clone());
            if !std::rc::Rc::ptr_eq(&previous, &next) {
                let kept = crate::guide::lists::keep_in(local, previous);
                crate::guide::lists::restore(local, kept, next);
                // These open presentations also contain catalog row indices.
                crate::root::menu::close_silent(local);
                crate::root::chooser::close_silent(local);
            } else {
                crate::guide::lists::favorites_changed(local);
            }
        });
    });
}

/// Whether session `id`'s window has the sound. One player at most has
/// it; moving the keyboard focus between windows never changes which
/// (only Listen to this, its own Mute or volume, or the main player's
/// sound controls do; `listen.rs`).
pub fn audible(owner: Owner, id: SessionId) -> bool {
    crate::root::player_windows::is_audible(owner, id)
}

pub fn close(ui: nsh_core::prelude::Owner, id: SessionId) {
    let surface = crate::root::player_windows::sessions_untracked(ui)
        .into_iter()
        .find(|s| s.id == id)
        .map(|s| s.surface);
    if let Some(surface) = surface {
        crate::wiring::navigation::pointer_forget(surface);
        // One change: the window goes with its stream, never first showing
        // its guide as a stream that ends does.
        batch(|| {
            crate::playback::player::stop_surface(ui, surface);
            crate::root::player_windows::command(
                ui,
                crate::root::player_windows::WindowCommand::Close(id),
            );
        });
    }
}

/// Whether any player window is open.
pub fn any_open(owner: Owner) -> bool {
    crate::root::player_windows::any_open(owner)
}

/// The session of the player window on `surface`, if one is open.
pub fn session_on(owner: Owner, surface: usize) -> Option<SessionId> {
    crate::root::player_windows::on_surface_untracked(owner, surface).map(|session| session.id)
}

/// Closes every player window, as Patina does itself (another playlist is
/// shown). That never quits: a main window that closing hid shows again
/// first, so the windows going away are not its last (#475).
pub fn close_all(ui: nsh_core::prelude::Owner) {
    if crate::wiring::navigation::main_hidden() {
        crate::wiring::navigation::show_main();
    }
    let ids: Vec<_> = crate::root::player_windows::sessions_untracked(ui)
        .into_iter()
        .map(|s| s.id)
        .collect();
    for id in ids {
        close(ui, id);
    }
}

pub fn bind(ui: nsh_core::prelude::Owner) {
    MAIN.set(Some(ui));
    cleanup(|| MAIN.set(None));
    effect(move || {
        crate::root::shared::data_version(ui);
        untracked(|| {
            let sessions = crate::root::player_windows::sessions(ui);
            let schedule = crate::wiring::runtime_owner::schedule();
            for session in sessions.into_iter().filter(|s| s.playing) {
                match schedule.find_channel(&session.channel) {
                    Some(channel) => crate::root::player::player(ui)
                        .stream(session.surface)
                        .channel
                        .set(Some(channel)),
                    // Gone from the guide: the window stays, on its guide
                    // with nothing playing (`player_content`).
                    None => crate::playback::player::stop_surface(ui, session.surface),
                }
            }
        });
    });
}

pub fn windows(
    ui: nsh_core::prelude::Owner,
    back_action: fn(nsh_core::prelude::Owner) -> bool,
    install_stores: fn(
        nsh_core::prelude::Owner,
        nsh_core::prelude::Owner,
        usize,
    ) -> Rc<crate::stores::window::SecondaryStores>,
) -> impl IntoElement {
    view().children((1..crate::playback::player::SURFACES).map(move |surface| {
        when(
            move || mounted(ui, surface),
            move || player_window(ui, surface, back_action, install_stores),
        )
    }))
}

fn player_window(
    ui: nsh_core::prelude::Owner,
    surface: usize,
    back_action: fn(nsh_core::prelude::Owner) -> bool,
    install_stores: fn(
        nsh_core::prelude::Owner,
        nsh_core::prelude::Owner,
        usize,
    ) -> Rc<crate::stores::window::SecondaryStores>,
) -> impl IntoElement {
    let session = crate::root::player_windows::on_surface_untracked(ui, surface).unwrap();
    let id = session.id;
    let from = WINDOWS.with(|w| w.borrow().opened_from);
    let area = from
        .and_then(|from| from.display)
        .and_then(|display| untracked(|| nsh_core::element::desktop::display(display)))
        .map(|display| display.visible_bounds);
    let size = opening_size(from, area);
    let compact =
        move || crate::root::player_windows::on_surface(ui, surface).is_some_and(|s| s.compact);
    let window = nsh_core::element::desktop::window()
        .id(format!("player-window-{}", id.0))
        .title(move || {
            if compact() {
                return iptv_player_mpv::pip_window::TITLE.to_owned();
            }
            crate::root::shared::guide_data(ui);
            let Some(channel) = crate::root::player::player(ui)
                .stream(surface)
                .channel
                .get()
            else {
                return "Patina".to_owned();
            };
            let channel = crate::kit::listing_labels::channel_with_score_privacy(
                &crate::channel_name(channel),
                None,
                crate::root::sports_watch::protects_playback_labels(ui),
            );
            // Which window has the sound shows in its title, where the
            // taskbar and window switcher show it too (`docs/interaction.md`).
            if audible(ui, id) {
                channel
            } else {
                crate::kit::i18n::trf("{channel} · muted", &[("channel", channel.as_str().into())])
            }
        })
        .default_size(size)
        .attributes(move || window_attributes(compact()))
        .on_open_change(move |_| close(ui, id))
        .content(move || player_content(ui, surface, id, size, back_action, install_stores));
    // A starting position only: resizing/fullscreen/control updates never
    // snap a window back after the viewer moves it. Linux leaves it to the
    // window manager (Wayland clients cannot place their windows).
    if !crate::host::LINUX
        && let Some(area) = area
    {
        return window.default_position(cascade_position(surface, area, size));
    }
    window
}

/// Room left above a window's content for the native title bar.
const TITLE_BAR: f32 = 32.0;

/// The content size a player window opens at: that of the window it is opened
/// from, or, from a maximized or full screen one, the size that one returns
/// to; no larger than the display's visible `area`.
fn opening_size(
    from: Option<WindowState>,
    area: Option<nsh_core::Bounds<nsh_core::Points>>,
) -> nsh_core::Size<nsh_core::Points> {
    let (mut width, mut height) = from.map_or((960.0, 540.0), |from| {
        let content = from.content_bounds.size;
        if from.mode == WindowMode::Normal {
            return (content.width.0, content.height.0);
        }
        // The normal bounds are the outer frame's: less what the frame
        // takes. A full-screen window shows none, so allow for its title
        // bar.
        let frame = from.bounds.size;
        let normal = from.placement.bounds.size;
        let title_bar = if from.mode == WindowMode::FullScreen {
            TITLE_BAR
        } else {
            (frame.height.0 - content.height.0).max(0.0)
        };
        (
            normal.width.0 - (frame.width.0 - content.width.0).max(0.0),
            normal.height.0 - title_bar,
        )
    });
    if let Some(area) = area {
        width = width.min(area.size.width.0);
        height = height.min(area.size.height.0 - TITLE_BAR);
    }
    nsh_core::Size::new(px(width), px(height))
}

fn window_attributes(compact: bool) -> nsh_core::desktop::WindowAttributes {
    crate::playback::pip_window::window_attributes(
        compact,
        Some(nsh_core::Size::new(px(640.0), px(360.0))),
    )
}

fn bind_pip(
    parent: nsh_core::prelude::Owner,
    local: nsh_core::prelude::Owner,
    id: SessionId,
    window: nsh_core::element::desktop::WindowRef,
    back_action: fn(nsh_core::prelude::Owner) -> bool,
) {
    use nsh_core::desktop::WindowFrame;
    let saved = std::cell::Cell::new(None);
    let was_compact = std::cell::Cell::new(false);
    let compacting =
        crate::playback::pip_window::Compacting::new(iptv_player_mpv::arrange_compact_window);
    compacting.watch(&window);
    let key_window = window.clone();
    on_key("escape", move |_| {
        if crate::playback::pip::exit(local, iptv_presentation::pip_window::Exit::BackToApp) {
            return;
        }
        if crate::wiring::navigation::top_overlay(local).is_some() {
            back_action(local);
            return;
        }
        if key_window
            .state()
            .is_some_and(|s| s.mode == WindowMode::FullScreen)
        {
            key_window.set_mode(WindowMode::Normal);
            return;
        }
        // Then as Back in the main window: the video goes back to this
        // window's guide, and its guide steps back towards the rail.
        back_action(local);
    });
    effect(move || {
        let compact = crate::playback::pip::in_window(local);
        if was_compact.replace(compact) == compact {
            return;
        }
        untracked(|| {
            // A window going away keeps its presentation.
            if !crate::root::player_windows::sessions(parent)
                .iter()
                .any(|s| s.id == id)
            {
                return;
            }
            crate::root::player_windows::command(
                parent,
                crate::root::player_windows::WindowCommand::SetCompact(id, compact),
            );
            if compact {
                saved.set(window.state().map(|s| s.placement));
                let (w, h) = crate::playback::pip_window::size_for(
                    crate::root::player::player(local).main().size.get(),
                );
                compacting.enter(
                    &window,
                    window_attributes(true),
                    WindowFrame {
                        width: Some(px(w)),
                        height: Some(px(h)),
                        ..Default::default()
                    },
                );
            } else {
                compacting.leave(&window, window_attributes(false), saved.take());
                crate::root::play_bar::pointer_moved(local);
            }
            window.focus();
        });
    });
}

fn cascade_position(
    surface: usize,
    area: nsh_core::Bounds<nsh_core::Points>,
    size: nsh_core::Size<nsh_core::Points>,
) -> nsh_core::desktop::WindowPosition {
    // Separate title bars on the opener's display, including screens to the
    // left/above the primary. Leave room for the native title bar too.
    let x_step = ((area.size.width.0 - size.width.0).max(0.0) / 4.0).min(72.0);
    let y_step = ((area.size.height.0 - size.height.0 - TITLE_BAR).max(0.0) / 4.0).min(56.0);
    nsh_core::desktop::WindowPosition::At(nsh_core::geometry::point(
        px(area.origin.x.0 + x_step * surface as f32),
        px(area.origin.y.0 + y_step * surface as f32),
    ))
}

/// Reuse the app's actual full-screen player views with a window-local
/// presentation context. Its main stream aliases this auxiliary surface.
fn player_content(
    parent: nsh_core::prelude::Owner,
    surface: usize,
    id: SessionId,
    size: nsh_core::Size<nsh_core::Points>,
    back_action: fn(nsh_core::prelude::Owner) -> bool,
    install_stores: fn(
        nsh_core::prelude::Owner,
        nsh_core::prelude::Owner,
        usize,
    ) -> Rc<crate::stores::window::SecondaryStores>,
) -> impl IntoElement {
    let initial = crate::root::player_windows::on_surface_untracked(parent, surface).unwrap();
    // Before anything reads a size: this window's guide, controls and video
    // lay out in it, not in the main window.
    let viewport = crate::kit::viewport::provide(size);
    let local = nsh_core::prelude::Owner::current();
    // This presentation controls the already-mounted native surface. The
    // catalog and settings are shared; overlays and input state are fresh.
    let local_touch =
        crate::kit::facts::TouchHook::new(move || crate::root::chrome::touched(local));
    let crate::stores::window::SecondaryStores {
        channels_list: local_channels_list,
        chooser: local_chooser,
        chrome: local_chrome,
        guide: local_guide,
        media: local_media,
        menu: local_menu,
        organization: local_organization,
        panels: local_panels,
        parental: local_parental,
        picker: _,
        pip: local_pip,
        play_bar: local_play_bar,
        player: _local_player,
        player_windows: _local_player_windows,
        search: local_search,
        shared: local_shared,
    } = *install_stores(local, parent, surface);
    let local_kit =
        crate::kit::facts::Kit::new(local_shared.theme_facts(), local_chrome.input_facts());
    // A window opened on a channel plays it full screen; New window's opens
    // on its guide.
    if initial.playing {
        crate::root::chrome::apply(
            local,
            crate::root::chrome::ChromeCommand::ApplyMode(
                crate::kit::mode::Action::EnterFullscreen,
            ),
        );
    }
    crate::root::chrome::apply(
        local,
        crate::root::chrome::ChromeCommand::SetInput(crate::Input::Pointer),
    );
    crate::root::chrome::apply(
        local,
        crate::root::chrome::ChromeCommand::SetLastPress(crate::Input::Pointer),
    );
    crate::root::player::command(
        local,
        crate::root::player::PlayerCommand::SetPaused(initial.paused),
    );
    if !initial.playing
        && let Some(channel) =
            crate::wiring::runtime_owner::schedule().find_channel(&initial.channel)
    {
        crate::guide::lists::show_channel(local, channel);
    }
    follow_clock(
        move || crate::root::guide::focus_now(parent),
        move |now, view| {
            crate::root::guide::command(
                local,
                crate::root::guide::GuideCommand::Tick { now, view },
            );
        },
        move || crate::guide::lists::view(local),
    );
    local_media.seed(initial.volume, initial.audio_delay);
    effect(move || {
        let paused = crate::root::player::paused(local);
        untracked(|| {
            crate::root::player_windows::command(
                parent,
                crate::root::player_windows::WindowCommand::SetPaused(id, paused),
            )
        });
    });
    effect(move || {
        let volume = local_media.volume();
        untracked(|| {
            crate::root::player_windows::command(
                parent,
                crate::root::player_windows::WindowCommand::SetVolume(id, volume),
            )
        });
    });
    effect(move || {
        let delay = local_media.delay_ms();
        untracked(|| {
            crate::root::player_windows::command(
                parent,
                crate::root::player_windows::WindowCommand::SetAudioDelay(id, delay),
            )
        });
    });
    effect(move || {
        let muted = !audible(parent, id);
        untracked(|| local_media.set_local_muted(muted));
    });
    effect(move || {
        if let Some(key) = crate::root::player::player(parent)
            .stream(surface)
            .key
            .get()
        {
            untracked(|| {
                crate::root::player_windows::command(
                    parent,
                    crate::root::player_windows::WindowCommand::Retarget(id, key),
                )
            });
        }
    });
    let window = nsh_core::element::desktop::current_window();
    crate::wiring::navigation::keep_window_reachable(window.clone());
    WINDOWS.with(|w| w.borrow_mut().open.insert(surface, window.clone()));
    follow_lists(local);
    crate::wiring::data::pages::bind_window(local, surface);
    crate::guide::lists::bind_categories(local);
    let input = stored(Some(crate::wiring::navigation::bind_input(local)));
    crate::playback::pip::bind(local);
    bind_pip(parent, local, id, window.clone(), back_action);
    // Its stream ended (Stop, a refused or locked channel, a channel gone
    // from the guide): out of compact, and on to its guide with nothing
    // playing.
    let was_playing = std::cell::Cell::new(initial.playing);
    effect(move || {
        let playing = crate::root::player_windows::sessions(parent)
            .into_iter()
            .find(|s| s.id == id)
            .map(|s| s.playing);
        let Some(playing) = playing else { return };
        if was_playing.replace(playing) && !playing {
            untracked(|| {
                crate::playback::pip::exit(local, iptv_presentation::pip_window::Exit::BackToApp);
                batch(|| {
                    crate::root::player::command(
                        local,
                        crate::root::player::PlayerCommand::CancelPendingZap,
                    );
                    crate::root::guide::command(
                        local,
                        crate::root::guide::GuideCommand::ResetBrowsePlayback,
                    );
                    crate::root::player::command(
                        local,
                        crate::root::player::PlayerCommand::SetPaused(false),
                    );
                    crate::root::chrome::apply(
                        local,
                        crate::root::chrome::ChromeCommand::ApplyMode(
                            crate::kit::mode::Action::ReturnToBrowse,
                        ),
                    );
                });
            });
        }
    });
    // The window the viewer is in, for the app-wide New window (`FOCUSED`):
    // from the first focus the platform reports, then each change. A new
    // window has no state yet when this runs, and the first state the app
    // sees can already be focused, which `on_focus_change` takes as its
    // starting point rather than a change: the macOS File menu's New window
    // then opened from the main window.
    let was_focused = std::cell::Cell::new(None);
    let focus_window = window.clone();
    effect(move || {
        let Some(focused) = focus_window.state().map(|s| s.focused) else {
            return;
        };
        if was_focused.replace(Some(focused)) == Some(focused) {
            return;
        }
        FOCUSED.with(|f| {
            if focused {
                f.set(Some((surface, local)));
            } else if f.get().is_some_and(|(s, ..)| s == surface) {
                f.set(None);
            }
        });
        // Its notices show in it while the viewer is in it; leaving it
        // (for the main window, or another app) sends them back to the
        // main window, unless another player window took the focus first.
        if focused {
            crate::kit::toast::set_active(surface);
        } else if crate::kit::toast::active() == surface {
            crate::kit::toast::set_active(0);
        }
    });
    cleanup(move || {
        WINDOWS.with(|w| w.borrow_mut().open.remove(&surface));
        FOCUSED.with(|f| {
            if f.get().is_some_and(|(s, ..)| s == surface) {
                f.set(None);
            }
        })
    });
    // Leaving full screen for its guide closes the panels, as in the main
    // window.
    effect(move || {
        if crate::root::chrome::mode(local) != crate::ViewMode::Fullscreen {
            crate::root::panels::command(local, crate::root::panels::PanelCommand::Hide);
        }
    });
    crate::playback::browse_playback::bind(local);
    crate::root::play_bar::bind(local);
    crate::root::play_bar::pointer_moved(local);
    #[cfg(feature = "test-support")]
    if std::env::var_os("PATINA_GUIDE_WINDOW_WALKTHROUGH").is_some() {
        crate::root::play_bar::hover(local, true);
        let _reveal = set_timeout(std::time::Duration::from_secs(9), move || {
            crate::root::play_bar::pointer_moved(local)
        });
        if std::env::var_os("PATINA_GUIDE_PIP_WALKTHROUGH").is_some() {
            let _compact = set_timeout(std::time::Duration::from_secs(2), move || {
                crate::playback::pip::enter(local);
            });
        }
    }

    // Keep the controls visible for the first moments of a newly opened player.
    let _show = set_timeout(std::time::Duration::from_millis(250), move || {
        crate::root::play_bar::pointer_moved(local)
    });
    // Where the window's video shows: all of it while compact, else where
    // its view mode puts its player (the guide's preview, full screen,
    // beside the channel list), as in the main window.
    let video_rect = move || {
        if crate::playback::pip::in_window(local) {
            let w = crate::kit::viewport::size();
            return (0.0, 0.0, w.width.0, w.height.0);
        }
        crate::root::player::layout_rect(local, 0)
    };
    crate::wiring::navigation::input_window(view().flex_1(), input)
        .test_id(&format!("auxiliary-player-{}", id.0))
        .bg(rgb(0x000000))
        .on_layout(move |b: &nsh_core::Bounds<nsh_core::Points>| {
            if viewport.get_untracked() != b.size {
                viewport.set(b.size);
            }
        })
        // Which pointer presses its controls, as in the main window.
        .on_touch(move |e: &nsh_core::TouchEvent| {
            // What a press here says shows here.
            if e.phase == nsh_core::TouchPhase::Start {
                crate::kit::toast::set_active(surface);
            }
            crate::root::chrome::pointer_down(local, e)
        })
        .on_mouse_enter(move |e: &MouseEvent| {
            let at = e.page_position;
            crate::wiring::navigation::pointer_entered(surface, at.x.0, at.y.0);
            if !crate::playback::pip::in_window(local)
                && !untracked(|| {
                    crate::wiring::navigation::overlay_open(
                        local,
                        Overlay::keeps_pointer_from_play_bar,
                    )
                })
            {
                crate::root::chrome::touched(local);
                crate::root::play_bar::pointer_moved(local);
            }
        })
        .on_mouse_move(move |event: &MouseEvent| {
            if !crate::playback::pip::in_window(local) {
                crate::wiring::navigation::pointer_moved(local, event);
            }
        })
        // Under the video, the guide's region colors (as in the main
        // window); none in the compact presentation, all video.
        .child(when(
            move || !crate::playback::pip::in_window(local),
            move || crate::guide::panels::backdrop(local_guide, local_kit),
        ))
        // One video view for the window's life: the view mode moves it
        // (the guide's preview, full screen), never hides or remounts it.
        .child(
            native(iptv_player_mpv::PIP_VIEW)
                .test_id(&format!("auxiliary-video-{}", id.0))
                .prop("surface", move || serde_json::json!(surface))
                .prop("compact", move || {
                    serde_json::json!(crate::playback::pip::in_window(local))
                })
                .absolute()
                .left(move || px(video_rect().0))
                .top(move || px(video_rect().1))
                .w(move || px(video_rect().2))
                .h(move || px(video_rect().3)),
        )
        .child(when(
            move || crate::playback::pip::in_window(local),
            move || crate::playback::pip_window::chrome(local_pip, local_touch),
        ))
        .child(when(
            move || !crate::playback::pip::in_window(local),
            move || {
                let window = window.clone();
                let description_bottom = move || {
                    if crate::root::play_bar::shows(local) {
                        crate::root::play_bar::height(local) + 8.0
                    } else {
                        40.0
                    }
                };
                let fullscreen =
                    move || crate::root::chrome::mode(local) == crate::ViewMode::Fullscreen;
                view()
                    .absolute()
                    .inset_0()
                    // The window's own guide, over its video's preview.
                    .child(when(
                        move || !fullscreen(),
                        move || {
                            view()
                                .absolute()
                                .inset_0()
                                .child(crate::wiring::navigation::guide_layer(local))
                        },
                    ))
                    .child(when(fullscreen, move || {
                        let window = window.clone();
                        view()
                            .absolute()
                            .inset_0()
                            .label(move || tr("Video"))
                            .on_press(move |event: &PressEvent| {
                                crate::root::chrome::touched(local);
                                crate::wiring::navigation::toggle_panels(local);
                                if event.clicks == 2 {
                                    let full = window.state().is_some_and(|s| {
                                        s.mode == nsh_core::desktop::WindowMode::FullScreen
                                    });
                                    window.set_mode(if full {
                                        nsh_core::desktop::WindowMode::Normal
                                    } else {
                                        nsh_core::desktop::WindowMode::FullScreen
                                    });
                                }
                            })
                    }))
                    .child(crate::playback::player_panels::status(
                        local_panels,
                        crate::root::chrome::kit(local),
                        local_touch,
                        || false,
                        || 0.0,
                    ))
                    .child(crate::playback::player_panels::layer(
                        local_panels,
                        crate::root::chrome::kit(local),
                        local_touch,
                    ))
                    .child(crate::screens::channels_view::layer(
                        local_channels_list,
                        crate::root::chrome::kit(local),
                        local_touch,
                    ))
                    .child(crate::screens::search_view::layer(
                        local_search,
                        crate::root::chrome::kit(local),
                        local_touch,
                        move || Overlay::Search.accessibility_covered(local),
                    ))
                    .child(crate::wiring::navigation::menu_layer(
                        local_menu,
                        local_kit,
                        local_touch,
                        move || Overlay::Menu.accessibility_hidden(local),
                        move || Overlay::Description.accessibility_covered(local),
                        move || Overlay::Description.accessibility_hidden(local),
                        description_bottom,
                    ))
                    .child(crate::wiring::navigation::chooser_layer(
                        local_chooser,
                        crate::root::chrome::kit(local),
                        local_touch,
                        false,
                        move || {
                            if crate::root::play_bar::shows(local) {
                                crate::root::play_bar::height(local) + 16.0
                            } else {
                                40.0
                            }
                        },
                        move || Overlay::Chooser.accessibility_hidden(local),
                        // AirPlay belongs only to the main window.
                        view,
                    ))
                    .child(crate::wiring::navigation::playlist_layer(
                        local_menu,
                        local_kit,
                        local_touch,
                        move || Overlay::PlaylistMenu.accessibility_hidden(local),
                        move || Overlay::PlaylistMenu.accessibility_covered(local),
                        move || Overlay::Description.accessibility_hidden(local),
                        description_bottom,
                    ))
                    .child(crate::library_ui::organization_view::layer(
                        local_organization,
                        crate::root::chrome::kit(local),
                        local_touch,
                        move || Overlay::Organization.accessibility_covered(local),
                        move || crate::root::organization::inline_layout(local),
                    ))
                    // A protected channel's PIN, asked where it was picked.
                    .child(crate::screens::parental_view::layer(
                        local_parental,
                        crate::root::chrome::kit(local),
                        local_touch,
                    ))
                    .child(crate::playback::play_bar::layer(
                        local_play_bar,
                        crate::root::chrome::kit(local),
                        local_touch,
                        move || back_action(local),
                    ))
            },
        ))
        // Its own notice line, over everything else (also while compact).
        .child(crate::kit::toast::window_layer(
            surface,
            move || {
                if !crate::playback::pip::in_window(local) && crate::root::play_bar::shows(local) {
                    crate::kit::toast::Placement::BottomAbove(crate::root::play_bar::height(local))
                } else {
                    crate::kit::toast::Placement::Bottom
                }
            },
            move || !crate::wiring::navigation::any_overlay_open(local),
        ))
}

#[cfg(test)]
mod tests {
    use super::{cascade_position, follow_clock, opening_size};
    use crate::stores::player_windows::PlayerWindowsStore;
    use nsh_core::desktop::{WindowMode, WindowPlacement, WindowPosition, WindowState};
    use nsh_core::geometry::{Bounds, point, px, size};
    use nsh_core::prelude::*;

    #[component]
    fn LocalStateHarness() -> impl IntoElement {
        use iptv_core::guide::{Schedule, SyntheticSchedule};
        use iptv_presentation::lists::{ALL, ChannelList, ListView};
        use std::rc::Rc;

        let catalog: Rc<dyn Schedule> = Rc::new(SyntheticSchedule);
        let list = Rc::new(ChannelList::build(ALL, &*catalog, &[], &[]));
        let parent = Owner::current();
        let parent_guide = crate::stores::guide::GuideStore::new(
            list.clone(),
            crate::stores::guide::GuideHooks::default(),
        );
        crate::stores::window::FixtureStores::default()
            .with(parent_guide)
            .provide();

        let (local_owner, ()) = nsh_core::element::create_root(|| {
            let local_guide = crate::stores::guide::GuideStore::new_secondary(
                parent_guide,
                crate::stores::guide::GuideHooks::default(),
            );
            let initial_focus = local_guide.focus_untracked();
            local_guide.command(crate::root::guide::GuideCommand::RestorePlace {
                channel: 2,
                cursor: initial_focus.cursor,
                window: initial_focus.window,
            });
            crate::stores::window::FixtureStores::default()
                .with(local_guide)
                .provide();
            let local = Owner::current();
            let view_catalog = catalog.clone();
            let view_list = list.clone();
            follow_clock(
                move || crate::root::guide::focus_now(parent),
                move |now, view| {
                    crate::root::guide::command(
                        local,
                        crate::root::guide::GuideCommand::Tick { now, view },
                    );
                },
                move || ListView::new(view_catalog.clone(), view_list.clone()),
            );
        });
        cleanup(move || local_owner.dispose());

        let windows = PlayerWindowsStore::new();
        let parent_view_catalog = catalog.clone();
        let parent_view_list = list.clone();
        view()
            .child(text(move || {
                let f = crate::root::guide::focus(local_owner);
                format!("minute {} channel {}", f.now, f.channel)
            }))
            .child(
                view()
                    .label("Next minute")
                    .w(px(220.0))
                    .h(px(40.0))
                    .on_press(move || {
                        let next = crate::root::guide::focus_now_untracked(parent) + 60;
                        crate::root::guide::command(
                            parent,
                            crate::root::guide::GuideCommand::Tick {
                                now: next,
                                view: ListView::new(
                                    parent_view_catalog.clone(),
                                    parent_view_list.clone(),
                                ),
                            },
                        );
                    }),
            )
            .child(text(move || {
                format!("sessions {}", windows.session_count())
            }))
            .child(
                view()
                    .label("Refuse session")
                    .w(px(220.0))
                    .h(px(40.0))
                    .on_press(move || {
                        windows.admit_auxiliary("generated".into(), |surface| {
                            assert_eq!(surface, 1);
                            false
                        });
                    }),
            )
            .child(
                view()
                    .label("Admit session")
                    .w(px(220.0))
                    .h(px(40.0))
                    .on_press(move || {
                        windows.admit_auxiliary("generated".into(), |surface| {
                            assert_eq!(surface, 1);
                            true
                        });
                    }),
            )
    }

    #[test]
    fn window_clock_follows_parent_without_replacing_local_channel_focus() {
        let mut app = crate::test_support::headless::Headless::start(
            nsh_engine::EngineConfig::new(nsh_core::element::Root::of::<LocalStateHarness>()),
        )
        .unwrap();
        app.wait_for("text:minute 0 channel 2").unwrap();
        app.press("label:Next minute").unwrap();
        app.wait_for("text:minute 60 channel 2").unwrap();
    }

    #[test]
    fn refused_admission_leaves_no_session_and_the_same_channel_can_be_opened_again() {
        let mut app = crate::test_support::headless::Headless::start(
            nsh_engine::EngineConfig::new(nsh_core::element::Root::of::<LocalStateHarness>()),
        )
        .unwrap();
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };
        app.wait_for("text:sessions 0").unwrap();
        let published = Arc::new(AtomicBool::new(false));
        let observed = Arc::clone(&published);
        app.observe(move |_, batch| {
            if batch.items.iter().any(|item| {
                matches!(item, nsh_core::MountItem::Text { text, .. } if text.text == "sessions 1")
            }) {
                observed.store(true, Ordering::Relaxed);
            }
        });
        app.press("label:Refuse session").unwrap();
        assert!(app.screen().matches("text:sessions 0").unwrap());
        assert!(!published.load(Ordering::Relaxed));
        app.press("label:Admit session").unwrap();
        app.wait_for("text:sessions 1").unwrap();
        assert!(published.load(Ordering::Relaxed));
    }

    #[test]
    fn opening_positions_separate_title_bars_on_an_offset_display() {
        let area = Bounds::new(point(px(-1512.0), px(-200.0)), size(px(1512.0), px(900.0)));
        let positions: Vec<_> = (1..=3)
            .map(
                |surface| match cascade_position(surface, area, size(px(960.0), px(540.0))) {
                    WindowPosition::At(at) => at,
                    _ => unreachable!(),
                },
            )
            .collect();
        for pair in positions.windows(2) {
            assert!(pair[0].x.0 < pair[1].x.0 && pair[0].y.0 < pair[1].y.0);
        }
        for at in positions {
            assert!(at.x.0 >= -1512.0 && at.x.0 + 960.0 <= 0.0);
            assert!(at.y.0 >= -200.0 && at.y.0 + 572.0 <= 700.0);
        }
    }

    #[test]
    fn opening_positions_do_not_push_small_display_title_bars_offscreen() {
        let area = Bounds::new(point(px(100.0), px(30.0)), size(px(960.0), px(540.0)));
        assert_eq!(
            cascade_position(3, area, area.size),
            WindowPosition::At(area.origin)
        );
    }

    fn window(mode: WindowMode, frame: (f32, f32), normal: (f32, f32)) -> WindowState {
        let at = |(w, h): (f32, f32)| Bounds::new(point(px(0.0), px(0.0)), size(px(w), px(h)));
        let mut state = WindowState::new(at(frame), WindowPlacement::new(mode, at(normal)));
        state.content_bounds = at((frame.0, frame.1 - 30.0));
        state
    }

    #[test]
    fn a_new_window_takes_the_size_of_the_one_it_opens_from() {
        let from = window(WindowMode::Normal, (800.0, 530.0), (800.0, 530.0));
        assert_eq!(opening_size(Some(from), None), size(px(800.0), px(500.0)));
        // From a maximized window: the size it returns to.
        let from = window(WindowMode::Maximized, (1920.0, 1050.0), (800.0, 530.0));
        assert_eq!(opening_size(Some(from), None), size(px(800.0), px(500.0)));
        // From a full-screen one, which shows no frame to measure.
        let mut from = window(WindowMode::FullScreen, (1920.0, 1080.0), (800.0, 532.0));
        from.content_bounds = from.bounds;
        assert_eq!(opening_size(Some(from), None), size(px(800.0), px(500.0)));
        assert_eq!(opening_size(None, None), size(px(960.0), px(540.0)));
    }

    #[test]
    fn a_new_window_fits_the_display_with_its_title_bar() {
        let area = Bounds::new(point(px(0.0), px(0.0)), size(px(1000.0), px(700.0)));
        let from = window(WindowMode::Normal, (1600.0, 930.0), (1600.0, 930.0));
        assert_eq!(
            opening_size(Some(from), Some(area)),
            size(px(1000.0), px(668.0))
        );
    }
}
