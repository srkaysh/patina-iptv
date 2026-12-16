//! Remote input: NSH keystrokes → `iptv_nav` keys → short/long presses →
//! context keymap → actions applied to the app state.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use iptv_nav::{
    Action, Context, Decision, HeldPresses, Keymap, Phase, Press, RemoteKey, SourceTime,
};
use nsh_core::keymap::Keystroke;
use nsh_core::prelude::*;
use nsh_core::{KeyCapture, KeyEvent};

use crate::guide::{Move, Pane};
use crate::shell::overlays::Overlay;
use crate::stores::settings_screen::PlaylistControl;
use crate::{Input, ViewMode};

mod back;
mod guide_actions;
mod keys;
mod modal_actions;
mod number;
mod player_actions;

pub(crate) use crate::kit::input::{
    DIGITS, KEYS, PROFILE, RemoteFocus, focus_remote_root, holds, keys_now, long_press,
};
pub(crate) use back::swallow_back;
use back::{act, swallow_release};
use keys::RawKeys;

/// Test support: whether the keyboard binding `name` ("enter") fires on
/// the platform's auto-repeats now. A headless keyboard sends no repeats;
/// the platform fires a binding again on one only when it repeats.
#[cfg(feature = "test-support")]
pub fn keyboard_repeats(name: &str) -> Option<bool> {
    keyboard_repeats::get(name)
}

#[cfg(feature = "test-support")]
mod keyboard_repeats {
    use std::collections::HashMap;
    use std::sync::Mutex;

    static REPEATS: Mutex<Option<HashMap<&'static str, bool>>> = Mutex::new(None);

    pub(super) fn set(name: &'static str, repeat: bool) {
        let mut repeats = REPEATS.lock().unwrap_or_else(|e| e.into_inner());
        repeats.get_or_insert_default().insert(name, repeat);
    }

    pub(super) fn get(name: &str) -> Option<bool> {
        let repeats = REPEATS.lock().unwrap_or_else(|e| e.into_inner());
        repeats.as_ref()?.get(name).copied()
    }
}

struct Nav {
    keymap: Keymap,
    presses: HeldPresses<Surface>,
    raw: RawKeys,
    /// Source timestamp recorded on `Phase::Down` (or the first observed
    /// `Phase::Repeat` when focus arrived mid-hold) for each held key.
    down_times: HashMap<RemoteKey, u64>,
    /// Keys whose press a PIN prompt or the remote editor took or cut
    /// short: their repeats and release do nothing until that key goes
    /// down afresh. A signal: a keyboard binding of such a key holds its
    /// auto-repeats meanwhile (`bind`).
    consumed: Signal<Vec<RemoteKey>>,
    /// The capture seen open and its session: one number for as long as
    /// it stays open, a new one for the next (even of the same prompt).
    capture: Option<(Capture, u64)>,
    sessions: u64,
    /// The capture session a Back went down in, until its release:
    /// Android's Back on that release closes only that one.
    back_in: Option<u64>,
}

/// What takes the keys: a PIN prompt (which one), the remote editor
/// waiting for a key, or the "Is this…?" card over a game (Sports), which
/// holds the arrows and OK while it shows.
#[derive(Clone, PartialEq)]
enum Capture {
    Pin(crate::stores::parental::Prompt),
    Editor,
    GameCheck,
}

impl Capture {
    fn owns(&self, key: RemoteKey) -> bool {
        *self != Self::GameCheck || game_check_takes(key)
    }
}

fn game_check_takes(key: RemoteKey) -> bool {
    matches!(
        key,
        RemoteKey::Left
            | RemoteKey::Right
            | RemoteKey::Up
            | RemoteKey::Down
            | RemoteKey::Ok
            | RemoteKey::Back
    )
}

/// What takes the keys now, if anything (tracked).
fn capture(ui: nsh_core::prelude::Owner) -> Option<Capture> {
    ui.run(crate::stores::window::WindowSet::lookup)
        .parental()
        .and_then(|store| store.prompt())
        .map(Capture::Pin)
        .or_else(|| {
            ui.run(crate::stores::window::WindowSet::lookup)
                .main(|main| main.remote_editor)
                .is_some_and(|store| store.capturing())
                .then_some(Capture::Editor)
        })
        .or_else(|| InputOwner::game_check(ui).then_some(Capture::GameCheck))
}

/// What owns input, finer than the keymap's [`Context`]: the info card and
/// the control strip are both `Controls`, the guide's panes both `Guide`.
/// A press that waits to tell a tap from a hold belongs to this surface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InputOwner {
    Overlay(Overlay),
    SettingsPlaylist(i64, PlaylistControl),
    ChannelList(iptv_presentation::channel_list::ListPane),
    Multiview,
    GameCheck,
    PlayBar,
    Card,
    Strip,
    Video,
    Pane(Pane),
}

impl InputOwner {
    /// Whether the "Is this…?" card over a game holds the arrows and OK.
    /// Readers ask here rather than Sports; it is not `owner()`, which
    /// ranks overlays first and itself reads the play bar.
    pub(crate) fn game_check(ui: Owner) -> bool {
        crate::root::sports_watch::asking(ui)
    }

    /// Whether the game question or a matching overlay covers the video.
    /// Consumers that distinguish screens from popups check the whole stack.
    pub(crate) fn covers_video(ui: Owner, includes: impl Fn(Overlay) -> bool) -> bool {
        crate::wiring::navigation::overlay_open(ui, includes) || Self::game_check(ui)
    }

    /// Whether a surface over the video owns focus while a rate switch waits.
    pub(crate) fn defers_rate_match(ui: Owner) -> bool {
        crate::wiring::navigation::top_overlay(ui)
            .is_some_and(|overlay| overlay != Overlay::KeepPictureMode)
            || Self::game_check(ui)
            || crate::root::panels::captures_input(ui)
            || crate::root::play_bar::shows(ui)
    }

    fn context(self) -> Context {
        match self {
            Self::Overlay(overlay) => overlay.key_context(),
            Self::SettingsPlaylist(..) => Overlay::Settings.key_context(),
            Self::ChannelList(_) => Overlay::ChannelList.key_context(),
            Self::Multiview => Context::Multiview,
            Self::PlayBar | Self::Card | Self::Strip => Context::Controls,
            Self::GameCheck | Self::Video => Context::Player,
            Self::Pane(Pane::Groups | Pane::Rail) => Context::Groups,
            Self::Pane(_) => Context::Guide,
        }
    }
}

/// The uppermost input owner. Game Check yields to registered overlays and
/// remains outside their stack because its own visibility reads that stack.
pub(crate) fn owner(ui: Owner) -> InputOwner {
    owner_for(ui, None)
}

fn owner_for(ui: Owner, key: Option<RemoteKey>) -> InputOwner {
    if let Some(overlay) = crate::wiring::navigation::top_overlay(ui) {
        if overlay == Overlay::ChannelList {
            crate::root::channels_list::pane(ui)
                .map(InputOwner::ChannelList)
                .unwrap_or(InputOwner::Overlay(overlay))
        } else if overlay == Overlay::Settings
            && let Some((id, control)) = crate::root::settings_screen::focused_playlist(ui)
        {
            InputOwner::SettingsPlaylist(id, control)
        } else {
            InputOwner::Overlay(overlay)
        }
    } else if crate::playback::multiview::is_open(ui) {
        InputOwner::Multiview
    } else if key.is_none_or(game_check_takes) && InputOwner::game_check(ui) {
        InputOwner::GameCheck
    } else if crate::root::chrome::mode(ui) == ViewMode::Fullscreen {
        if crate::root::play_bar::captures(ui) {
            InputOwner::PlayBar
        } else {
            match crate::root::panels::shown(ui) {
                iptv_presentation::panels::Shown::Card => InputOwner::Card,
                iptv_presentation::panels::Shown::Controls => InputOwner::Strip,
                _ => InputOwner::Video,
            }
        }
    } else {
        InputOwner::Pane(crate::root::guide::focus_pane(ui))
    }
}

type Surface = (Context, InputOwner);

fn surface(ui: Owner, key: RemoteKey) -> Surface {
    // A key the card passes through keeps its player owner if the card opens
    // during the press. The capture path cuts short only the keys it takes.
    let owner = owner_for(ui, Some(key));
    (owner.context(), owner)
}

impl Nav {
    fn new() -> Self {
        Nav {
            keymap: crate::shell::keymap::keymap(),
            presses: HeldPresses::default(),
            raw: RawKeys::default(),
            down_times: HashMap::new(),
            consumed: signal(Vec::new()),
            capture: None,
            sessions: 0,
            back_in: None,
        }
    }

    /// The session of capture `now` (none when nothing captures), and
    /// whether it just began.
    fn session(&mut self, now: Option<&Capture>) -> (Option<u64>, bool) {
        let Some(now) = now else {
            self.capture = None;
            return (None, false);
        };
        match &self.capture {
            Some((seen, id)) if seen == now => (Some(*id), false),
            _ => {
                self.sessions += 1;
                self.capture = Some((now.clone(), self.sessions));
                (Some(self.sessions), true)
            }
        }
    }

    fn is_consumed(&self, key: RemoteKey) -> bool {
        self.consumed.with_untracked(|c| c.contains(&key))
    }

    fn consume(&self, key: RemoteKey) {
        if !self.is_consumed(key) {
            self.consumed.update(|c| c.push(key));
        }
    }

    /// No longer consumed; whether it was.
    fn unconsume(&self, key: RemoteKey) -> bool {
        let was = self.is_consumed(key);
        if was {
            self.consumed.update(|c| c.retain(|k| *k != key));
        }
        was
    }

    fn source_time(
        &mut self,
        key: RemoteKey,
        phase: Phase,
        event: &KeyEvent,
    ) -> Option<SourceTime> {
        let event_ms = event_time_ms(event);
        match phase {
            Phase::Down => {
                if let Some(event_ms) = event_ms {
                    self.down_times.insert(key, event_ms);
                    Some(SourceTime {
                        down_ms: event_ms,
                        event_ms,
                    })
                } else {
                    self.down_times.remove(&key);
                    None
                }
            }
            Phase::Repeat => {
                let event_ms = event_ms?;
                let down_ms = *self.down_times.entry(key).or_insert(event_ms);
                Some(SourceTime { down_ms, event_ms })
            }
            Phase::Up => {
                let recorded = self.down_times.remove(&key);
                let event_ms = event_ms?;
                let down_ms = recorded.unwrap_or(event_ms);
                Some(SourceTime { down_ms, event_ms })
            }
        }
    }

    /// Consumes the capture's held keys until release or a fresh press.
    /// The verification card leaves other keys with their original owner.
    fn cut_short(&mut self, capture: &Capture) -> bool {
        let pending = self.presses.held_key().filter(|&key| capture.owns(key));
        let held = pending
            .into_iter()
            .chain(self.raw.keys().filter(|&key| capture.owns(key)));
        for key in held.collect::<Vec<_>>() {
            self.consume(key);
        }
        if pending.is_some() {
            self.presses.cancel();
        }
        pending.is_some()
    }

    /// Ends a held press in one place: the press state here, the Back
    /// guard and the held controls in [`PressEnding::apply`].
    fn end_press(&mut self, end: PressEnd) -> PressEnding {
        match end {
            PressEnd::Cancelled { key, down_ms } => {
                let cancelled = self.presses.cancel_key(key, down_ms);
                self.unconsume(key);
                let back = key == RemoteKey::Back;
                if back {
                    self.back_in = None;
                }
                PressEnding {
                    // Android never calls platform Back for a cancelled release.
                    guard: back.then_some(GuardStep::Disarm),
                    release_controls: cancelled,
                }
            }
            PressEnd::FocusLost => {
                let held = self.presses.held_key();
                self.down_times.clear();
                self.presses.cancel();
                PressEnding {
                    guard: (held == Some(RemoteKey::Back)).then_some(GuardStep::ArmForRelease),
                    release_controls: held.is_some(),
                }
            }
            PressEnd::LifecycleLost => {
                let held = self.presses.held_key();
                self.raw.clear();
                self.down_times.clear();
                self.back_in = None;
                self.presses.cancel();
                PressEnding {
                    // A held Back's release goes to whatever covered the app,
                    // never to Patina, so a guard a Long Back armed would
                    // swallow the viewer's next Back instead.
                    guard: Some(GuardStep::Disarm),
                    release_controls: held.is_some(),
                }
            }
            PressEnd::Settled { released } => PressEnding {
                guard: None,
                release_controls: released,
            },
        }
    }
}

/// How a held press ended without its release reaching the keymap.
/// Each way keeps what it must for a release that may still come.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PressEnd {
    /// The host ended this key's press without activating it (Android's
    /// cancelled `KeyUp`). A different key may still own the controls'
    /// deadline, so only this key's press ends.
    Cancelled {
        key: RemoteKey,
        down_ms: Option<u64>,
    },
    /// Another element inside the app took focus. `raw`, `consumed` and
    /// `back_in` stay, so prompts opening mid-hold still cut short held
    /// keys, and a held Back's release can still arrive as platform Back.
    FocusLost,
    /// The app left Active (window focus loss, system overlays,
    /// backgrounding): upstream NSH delivers no cancelled `KeyUp`
    /// (#4271, #4296), so every held key counts as released.
    LifecycleLost,
    /// The press machine already decided the press, or a prompt cut it
    /// short. `released`: nothing the controls wait for is held any more.
    Settled { released: bool },
}

/// What ending a press asks of the Back guard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GuardStep {
    /// A fresh decision: whatever an earlier Long Back armed is gone.
    Disarm,
    /// The held Back's release may still come as platform Back: swallow it.
    ArmForRelease,
}

/// The effects of an ended press: call [`PressEnding::apply`] once `Nav`
/// is no longer borrowed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
struct PressEnding {
    guard: Option<GuardStep>,
    release_controls: bool,
}

#[derive(Clone)]
pub(crate) struct InputScope {
    ui: nsh_core::prelude::Owner,
    nav: Rc<RefCell<Nav>>,
    owner: Owner,
}

impl InputScope {
    fn raw_event(&self, event: &KeyEvent, phase: Phase) {
        let (key, source) = {
            let mut nav = self.nav.borrow_mut();
            let key = nav.raw.key(event, phase, long_press());
            let source = key.and_then(|key| nav.source_time(key, phase, event));
            (key, source)
        };
        if let Some(key) = key {
            self.owner.run(|| {
                if phase == Phase::Up && event.cancelled {
                    // The host ended this press without activating its key.
                    // A different key may still own the controls' deadline.
                    let ending = self.nav.borrow_mut().end_press(PressEnd::Cancelled {
                        key,
                        down_ms: source.map(|time| time.down_ms),
                    });
                    ending.apply(self.ui);
                } else {
                    key_event(self.ui, &self.nav, key, phase, source);
                }
            });
        }
    }

    /// Cancels any pending hold when the root element loses focus (for example,
    /// a button or text field inside the same app taking focus). Leaves `raw`,
    /// `consumed`, and `back_in` intact so prompts opening mid-hold still cut
    /// short held keys.
    fn focus_lost(&self) {
        self.owner.run(|| {
            let ending = self.nav.borrow_mut().end_press(PressEnd::FocusLost);
            ending.apply(self.ui);
        });
    }

    /// Treats all held keys as released when app activity is lost (window focus
    /// loss, system overlays, backgrounding): upstream NSH delivers no
    /// cancelled `KeyUp` event (#4271, #4296).
    fn lifecycle_lost(&self) {
        self.owner.run(|| {
            let ending = self.nav.borrow_mut().end_press(PressEnd::LifecycleLost);
            ending.apply(self.ui);
        });
    }
}

fn event_time_ms(event: &KeyEvent) -> Option<u64> {
    if !crate::kit::input::source_timestamps() {
        return None;
    }
    if event.timestamp.is_finite() && event.timestamp > 0.0 {
        Some(event.timestamp.trunc() as u64)
    } else {
        None
    }
}

/// Listen on the window's root so a remote works before native focus exists.
pub(crate) fn window<V: Interactive>(view: V, input: Stored<Option<InputScope>>) -> V {
    let view = if long_press() {
        // Android returns focus to the native container after dismissing the
        // keyboard. A mounted app view keeps the raw listener in its key path.
        let focus = element_ref();
        provide_context(RemoteFocus(focus));
        view.focusable(true).element_ref(&focus)
    } else {
        view
    };
    let capture = if long_press() {
        KeyCapture::keys(
            KEYS.iter()
                .map(|(name, _)| *name)
                .filter(|name| !name.contains('+'))
                .chain(DIGITS)
                .map(|name| Keystroke::parse_with(name, false).expect("TV keyboard binding")),
        )
    } else {
        KeyCapture::None
    };
    view.capture_keys(capture)
        .on_key_down(move |event: &KeyEvent| {
            if let Some(input) = input.get() {
                let phase = if event.repeat {
                    Phase::Repeat
                } else {
                    Phase::Down
                };
                input.raw_event(event, phase);
            }
        })
        .on_key_up(move |event: &KeyEvent| {
            if let Some(input) = input.get() {
                input.raw_event(event, Phase::Up);
            }
        })
        .on_blur(move || {
            if let Some(input) = input.get() {
                input.focus_lost();
            }
        })
}

/// The surface that owns input now.
pub fn context(ui: &nsh_core::prelude::Owner) -> Context {
    owner(*ui).context()
}

/// A named keyboard binding fires again on auto-repeat (a held arrow
/// keeps moving). OK and Menu act once per physical press.
fn named_key_options(key: RemoteKey) -> KeyOptions {
    KeyOptions {
        repeat: !matches!(key, RemoteKey::Menu | RemoteKey::Ok),
        ..Default::default()
    }
}

/// Actions that a held key may activate only once on the current surface.
fn one_shot_action(
    action: Action,
    mode: ViewMode,
    context: Context,
    overlay: Option<Overlay>,
) -> bool {
    // Info and Program details open and close the details: a held key
    // must not do both.
    matches!(
        action,
        Action::ShowMenu | Action::ToggleFavorite | Action::ShowInfo | Action::ShowDetails
    ) || (action == Action::Select
        && (matches!(overlay, Some(Overlay::AppUpdate | Overlay::AppUpdateNotice))
            || (mode == ViewMode::Guide && context == Context::Guide)))
}

pub(crate) fn bind(ui: nsh_core::prelude::Owner) -> InputScope {
    focus_remote_root();
    number::bind(ui);
    let input = InputScope {
        ui,
        nav: Rc::new(RefCell::new(Nav::new())),
        owner: Owner::current(),
    };

    let digits = DIGITS
        .into_iter()
        .enumerate()
        .map(|(digit, name)| (name, RemoteKey::Digit(digit as u8)));
    let consumed = input.nav.borrow().consumed;
    // Named bindings omit the repeat phase. Ask NSH to suppress repeats
    // according to the current action, including custom key bindings.
    let one_shot_keys = computed(move || {
        let mode = crate::root::chrome::mode(ui);
        let context = context(&ui);
        let overlay = crate::wiring::navigation::top_overlay(ui);
        crate::root::shared::settings_version(ui);
        let keymap = crate::shell::keymap::keymap();
        KEYS.iter()
            .map(|&(_, key)| key)
            .chain((0..DIGITS.len() as u8).map(RemoteKey::Digit))
            .filter(|&key| {
                named_key_options(key).repeat
                    && keymap
                        .resolve(context, key, Press::Short)
                        .is_some_and(|action| one_shot_action(action, mode, context, overlay))
            })
            .collect::<Vec<_>>()
    });
    for (name, key) in KEYS.iter().copied().chain(digits) {
        if !long_press() || name.contains('+') {
            let nav = input.nav.clone();
            // A keyboard binding reports no phase: while a prompt has its
            // key consumed it does not repeat (the platform holds the
            // auto-repeats), so only a fresh press reaches it.
            let held_off = computed(move || {
                consumed.with(|c| c.contains(&key))
                    || one_shot_keys.with(|keys| keys.contains(&key))
            });
            effect(move || {
                let mut options = named_key_options(key);
                options.repeat &= !held_off.get();
                #[cfg(feature = "test-support")]
                keyboard_repeats::set(name, options.repeat);
                let nav = nav.clone();
                on_key_with(name, options, move |_| {
                    key_event(ui, &nav, key, Phase::Down, None)
                });
            });
        }
    }
    // A prompt or the editor that opens while a key is held (by touch,
    // say) takes that key as one a key event under it would.
    let nav = input.nav.clone();
    effect(move || {
        let now = capture(ui);
        let mut nav = nav.borrow_mut();
        if nav.session(now.as_ref()).1
            && let Some(capture) = now
        {
            nav.cut_short(&capture);
            let released = nav.presses.held_key().is_none();
            let ending = nav.end_press(PressEnd::Settled { released });
            drop(nav);
            ending.apply(ui);
        }
    });
    // Treat held keys as released when the app leaves Active (window focus
    // loss, system overlays, backgrounding): upstream NSH reports this via
    // `lifecycle()` rather than a cancelled KeyUp event (#4271, #4296).
    let lifecycle_input = input.clone();
    effect(move || {
        if lifecycle() != nsh_core::platform::Lifecycle::Active {
            lifecycle_input.lifecycle_lost();
        }
    });
    if crate::shell::desktop::DESKTOP {
        on_key("shift+f10", move |_| {
            // A compact window has no menus to show.
            if crate::playback::pip::in_window(ui) {
                return;
            }
            if context(&ui) == Context::Groups && crate::root::guide::focus_pane(ui) == Pane::Groups
            {
                crate::root::chrome::apply(
                    ui,
                    crate::root::chrome::ChromeCommand::SetInput(Input::Keys),
                );
                crate::guide::lists::settle(ui);
                let entry = crate::root::guide::focus_untracked(ui).group;
                crate::root::menu::open_group_options(ui, entry);
            } else {
                apply(ui, RemoteKey::Menu, Press::Short, Action::ShowMenu, false);
            }
        });
    }
    // Back on a PC keyboard: Backspace here (it does not fire while a text
    // field edits), Escape in `back::bind_back`.
    on_key("backspace", move |_| {
        if number::backspace(ui) {
            return;
        }
        crate::shell::back::go_back(ui);
    });
    // Desktop sound keys (remotes and tablets use the system volume). F11
    // (window full screen; Ctrl+Cmd+F on macOS) is the platform's.
    on_key("ctrl+m", move |_| crate::root::media::toggle_mute(ui));
    on_key("ctrl+up", move |_| {
        crate::root::media::step_volume(ui, true)
    });
    on_key("ctrl+down", move |_| {
        crate::root::media::step_volume(ui, false)
    });
    // macOS keeps Ctrl+Up/Down for Mission Control: Cmd+Up/Down there.
    if crate::host::MACOS {
        on_key("cmd+up", move |_| crate::root::media::step_volume(ui, true));
        on_key("cmd+down", move |_| {
            crate::root::media::step_volume(ui, false)
        });
    }
    // New window: Ctrl+N (macOS: Cmd+N, the File menu's, `desktop.rs`).
    if crate::host::PLAYER_POPUPS && !crate::host::MACOS {
        on_key("ctrl+n", move |_| {
            crate::guide::lists::settle(ui);
            crate::playback::player_windows::open_window(ui)
        });
    }
    // Spike shortcuts for the view modes, in every window (each has its
    // guide). A compact window, the main one too, has no guide to show.
    let view_keys = move || !crate::playback::pip::in_window(ui);
    on_key("o", move |_| {
        if untracked(view_keys) {
            crate::guide::lists::settle(ui);
            crate::root::chrome::apply(
                ui,
                crate::root::chrome::ChromeCommand::ApplyMode(
                    crate::kit::mode::Action::ToggleOverlay,
                ),
            )
        }
    });
    on_key("f", move |_| {
        if untracked(view_keys) {
            crate::guide::lists::settle(ui);
            crate::root::chrome::apply(
                ui,
                crate::root::chrome::ChromeCommand::ApplyMode(
                    crate::kit::mode::Action::ToggleFullscreen,
                ),
            )
        }
    });
    input
}

fn key_event(
    ui: nsh_core::prelude::Owner,
    nav: &Rc<RefCell<Nav>>,
    key: RemoteKey,
    phase: Phase,
    source: Option<SourceTime>,
) {
    // A key in a window: what it says shows in that window's notice line.
    let Some(window_surface) = crate::root::player::surface(ui) else {
        return;
    };
    crate::kit::toast::set_active(window_surface);
    // A compact window (any window's picture in picture) takes only the
    // transport keys, and Back (Escape on a keyboard), which brings it back
    // as it was.
    if crate::playback::pip::in_window(ui) {
        if key == RemoteKey::Back {
            // On release, so that no Back reaches the window it restores.
            if phase == Phase::Up {
                crate::playback::pip::exit(ui, iptv_presentation::pip_window::Exit::BackToApp);
            }
            return;
        }
        if !matches!(
            key,
            RemoteKey::PlayPause | RemoteKey::Play | RemoteKey::Pause | RemoteKey::Stop
        ) {
            return;
        }
    }
    if phase != Phase::Up {
        if key != RemoteKey::Back {
            crate::root::chrome::apply(
                ui,
                crate::root::chrome::ChromeCommand::SetExitDeadline(None),
            );
        }
        crate::playback::browse_playback::activity(ui);
        // PIN keys stay with the prompt, including a consumed key's repeats
        // after the prompt closes. They leave the startup row unclaimed.
        let consumed_repeat = phase == Phase::Repeat && nav.borrow().is_consumed(key);
        if !consumed_repeat && !matches!(untracked(|| capture(ui)), Some(Capture::Pin(_))) {
            crate::guide::lists::claim_row(ui);
        }
    }
    // Menu has no hold by default: held, its repeats would close and reopen
    // what its press opened (a menu, the play bar). A Menu press waiting to
    // tell short from long (a long binding of the user's) takes its repeats:
    // a waiting press never acts on a repeat as a tap, and with source
    // timestamps its first repeat is what decides the hold (the timer is
    // only the late fallback). Once decided, its repeats go again.
    if key == RemoteKey::Menu && phase == Phase::Repeat {
        let presses = &nav.borrow().presses;
        if presses.held_key() != Some(key) || presses.long_deadline_ms().is_none() {
            return;
        }
    }
    // A fresh Back: whatever an earlier one left armed is gone, before a
    // prompt below takes the key (its Back must not be swallowed).
    if key == RemoteKey::Back && phase == Phase::Down {
        crate::root::chrome::apply(ui, crate::root::chrome::ChromeCommand::BackGuardPressed);
    }
    // The "Is this…?" card holds the arrows, OK and Back; Ch±, Info, Menu
    // and the number keys act as they do over any video.
    let captured = untracked(|| capture(ui));
    let session = nav.borrow_mut().session(captured.as_ref()).0;
    if key == RemoteKey::Back {
        let mut nav = nav.borrow_mut();
        if phase == Phase::Down {
            nav.back_in = None;
        } else if let Some(began) = nav.back_in {
            // A Back that went down in a prompt: its repeats do nothing,
            // and once touch closed that prompt, Android's Back on its
            // release does not act on what it exposed.
            if phase == Phase::Up {
                nav.back_in = None;
                nav.unconsume(key);
                if session != Some(began) {
                    swallow_release(ui);
                }
            }
            return;
        }
    }
    if let (Some(capture), Some(session)) = (captured.filter(|capture| capture.owns(key)), session)
    {
        // A prompt or the editor takes the keys: a press pending from
        // before is cut short, and a key it takes acts nowhere else while
        // held.
        let mut nav = nav.borrow_mut();
        let pending = nav.cut_short(&capture);
        let ending = nav.end_press(PressEnd::Settled { released: pending });
        if phase == Phase::Up {
            // A remote's Back released here went down before this capture
            // (one that went down in it is `back_in`'s): Android's Back on
            // it does not dismiss the prompt, consumed or not.
            if key == RemoteKey::Back && long_press() {
                nav.consume(key);
            }
            release_consumed(ui, &nav, key);
        } else if phase == Phase::Down {
            nav.unconsume(key);
            let pin = matches!(capture, Capture::Pin(_));
            if key == RemoteKey::Back && (!pin || long_press()) {
                // The platform's Back (`go_back`) closes the PIN prompt or
                // cancels the editor's capture, once; acting here too
                // would also step back from what the prompt exposes.
                nav.back_in = Some(session);
            } else {
                nav.consume(key);
                drop(nav);
                if pin {
                    crate::root::chrome::apply(
                        ui,
                        crate::root::chrome::ChromeCommand::SetInput(crate::Input::Keys),
                    );
                    if let Some(store) = ui.run(crate::stores::window::WindowSet::lookup).parental()
                    {
                        store.remote(key);
                    }
                } else if capture == Capture::GameCheck {
                    // A key held as the card opened was cut short above
                    // and does nothing until released: only a fresh press
                    // reaches the card.
                    let action = match key {
                        RemoteKey::Left => Some(Action::MoveLeft),
                        RemoteKey::Right => Some(Action::MoveRight),
                        RemoteKey::Up => Some(Action::MoveUp),
                        RemoteKey::Down => Some(Action::MoveDown),
                        RemoteKey::Ok => Some(Action::Select),
                        _ => None,
                    };
                    if let Some(action) = action {
                        crate::root::chrome::apply(
                            ui,
                            crate::root::chrome::ChromeCommand::SetInput(crate::Input::Keys),
                        );
                        crate::root::sports_watch::key(ui, action);
                    }
                } else if let Some(store) = ui
                    .run(crate::stores::window::WindowSet::lookup)
                    .main(|main| main.remote_editor)
                {
                    store.capture(key);
                }
            }
        }
        // As before: the effects follow the prompt's own handling.
        ending.apply(ui);
        return;
    }
    {
        let mut nav = nav.borrow_mut();
        if phase == Phase::Down {
            nav.unconsume(key);
        } else if nav.is_consumed(key) {
            if phase == Phase::Up {
                nav.presses.cancel_key(key, source.map(|time| time.down_ms));
                release_consumed(ui, &nav, key);
            }
            return;
        }
    }
    // A key going down keeps the panels and the play bar up: a press that
    // waits to tell short from long must not find them gone on release.
    if phase != Phase::Up {
        keep_controls(ui);
    }
    let t = nsh_core::time::Instant::now();
    let here = surface(ui, key);
    let ctx = here.0;
    let (decision, deadline) = {
        let mut nav = nav.borrow_mut();
        if phase == Phase::Down {
            nav.keymap = crate::shell::keymap::keymap();
            if key == RemoteKey::Ok
                && !crate::shell::keymap::overridden(ctx, key)
                && (matches!(here.1, InputOwner::SettingsPlaylist(..))
                    || ctx == Context::Menu && crate::root::menu::has_focused_channel_answer(ui))
            {
                nav.keymap.set_override(iptv_nav::Binding {
                    context: Some(ctx),
                    key,
                    press: Press::Long,
                    action: Action::ShowMenu,
                });
            }
        }
        let now = crate::root::shared::now_ms(ui);
        // `remote.long_press`, taken up when a key goes down (a new press
        // ends whatever was held).
        let threshold = crate::wiring::settings::long_press_ms();
        if long_press() && phase == Phase::Down && nav.presses.threshold_ms() != threshold {
            nav.presses = HeldPresses::new(threshold);
        }
        // A seek key in a replay has no long press: held, it repeats. A
        // hold that closes the details over the video waits as its press
        // over the video did.
        let has_long = long_press()
            && (nav.keymap.has_long(ctx, key)
                || closes_details(ui, &nav.keymap, ctx, key, Press::Long))
            && (crate::shell::keymap::overridden(ctx, key)
                || !crate::playback::player_keys::seeks(ui, ctx, key));
        let decision = nav
            .presses
            .feed_timed(here, key, phase, now, source, has_long);
        let deadline = (phase == Phase::Down)
            .then(|| nav.presses.long_deadline_ms())
            .flatten()
            .map(|at| (at.saturating_sub(now), nav.presses.generation()));
        (decision, deadline)
    };
    // A card or bar on screen outlasts the wait (its own timeout can be
    // shorter than the long press): the release finds what was pressed.
    // Once the press is decided, their own timeout alone counts.
    let waiting = nav.borrow().presses.long_deadline_ms();
    // (Another key's release leaves a waiting press as it is.)
    match waiting {
        Some(at) if phase != Phase::Up => keep_controls_until(ui, at + 50),
        Some(_) => {}
        None => {
            let ending = nav
                .borrow_mut()
                .end_press(PressEnd::Settled { released: true });
            ending.apply(ui);
        }
    }
    let action = decision.and_then(|d| resolve(ui, &nav.borrow().keymap, d));
    if let Some((key, press, action)) = action {
        act_and_consume(
            ui,
            nav,
            key,
            press,
            action,
            phase == Phase::Repeat && press == Press::Short,
            phase != Phase::Up,
        );
    }
    // Stop/Guide can dispose an auxiliary window before this handler returns.
    if !crate::root::chrome::is_alive(ui) {
        return;
    }
    // IR remotes never auto-repeat: decide long press on a timer too. A press
    // with source timestamps (Android) is decided by its first auto-repeat
    // past the threshold or by its release's own duration; its timer is only
    // the fallback for remotes that never repeat, due
    // `iptv_nav::NO_REPEAT_HOLD_FALLBACK_MS` after the threshold, so a tap
    // whose release is stalled upstream of the app stays a tap (#457).
    // Before committing Long, round-trip through the platform's main thread
    // (Android's UI thread) so any release, cancel, or focus-loss reset
    // already queued there is processed first. If the press was resolved,
    // cancelled, or replaced, the generation check drops the stale timer.
    if let Some((wait_ms, generation)) = deadline {
        let nav = nav.clone();
        let owner = Owner::current();
        let _task = spawn(async move {
            timer(Duration::from_millis(wait_ms)).await;
            if nav.borrow().presses.generation() != generation {
                return;
            }
            if run_on_main_thread(|| ()).await.is_err() {
                return;
            }
            owner.run(|| {
                if !crate::root::chrome::is_alive(ui) {
                    return;
                }
                if nav.borrow().presses.generation() != generation {
                    return;
                }
                // The surface of the moment: a press whose surface changed
                // while it was held does nothing (`HeldPresses`), nor does one
                // that a PIN prompt or the remote editor now captures.
                let captured = untracked(|| capture(ui)).filter(|capture| capture.owns(key));
                let decision = nav
                    .borrow_mut()
                    .presses
                    .poll(surface(ui, key), crate::root::shared::now_ms(ui));
                let Some(decision) = decision else {
                    return;
                };
                let ending = nav
                    .borrow_mut()
                    .end_press(PressEnd::Settled { released: true });
                ending.apply(ui);
                if let Some(capture) = captured {
                    log::info!("iptv long press by timer dropped: a prompt took the keys");
                    nav.borrow_mut().cut_short(&capture);
                    return;
                }
                let action = resolve(ui, &nav.borrow().keymap, decision);
                if let Some((key, press, action)) = action {
                    log::info!("iptv long press by timer: {action:?}");
                    act_and_consume(ui, &nav, key, press, action, false, true);
                }
            });
        });
    }
    let us = t.elapsed().as_micros();
    if phase == Phase::Up && action.is_none() {
        return; // releases are logged only when they act (a deferred short press)
    }
    crate::root::chrome::apply(
        ui,
        crate::root::chrome::ChromeCommand::RecordKeyStat { elapsed_us: us },
    );
    let action = action.map(|(_, _, a)| a);
    log::info!(
        "iptv key={} phase={phase:?} ctx={ctx:?} action={action:?} n={} handler_us={us} mode={:?} panels={:?}",
        key.name(),
        crate::root::chrome::stats(ui).keys,
        crate::root::chrome::mode(ui),
        crate::root::panels::shown(ui)
    );
}

/// Keep a key that changes the details or opens the strip with that surface
/// until release, even when a timer decides its long press.
fn act_and_consume(
    ui: nsh_core::prelude::Owner,
    nav: &Rc<RefCell<Nav>>,
    key: RemoteKey,
    press: Press,
    action: Action,
    repeat: bool,
    held: bool,
) {
    let before = details_on_top(ui);
    act(ui, key, press, action, repeat);
    if held
        && crate::root::chrome::is_alive(ui)
        && (before != details_on_top(ui)
            || matches!(action, Action::ShowDetails | Action::ShowRecent))
    {
        nav.borrow().consume(key);
    }
}

/// The action a press decided on, after the player's remapping; none for
/// a press dropped because its surface changed during the hold.
fn resolve(
    ui: nsh_core::prelude::Owner,
    keymap: &Keymap,
    decision: Decision<Surface>,
) -> Option<(RemoteKey, Press, Action)> {
    match decision {
        Decision::Act {
            key,
            press,
            context: (ctx, owner),
        } => {
            if ctx == Context::Menu
                && (matches!(
                    crate::wiring::navigation::top_overlay(ui),
                    Some(
                        crate::shell::overlays::Overlay::Leave
                            | crate::shell::overlays::Overlay::KeepPictureMode
                    )
                ) || crate::root::menu::has_horizontal_stepper(ui))
            {
                match key {
                    RemoteKey::Left => return Some((key, press, Action::MoveLeft)),
                    RemoteKey::Right => return Some((key, press, Action::MoveRight)),
                    _ => {}
                }
            }
            let action = keymap.resolve(ctx, key, press).or_else(|| {
                // Tab advances through the update dialog's actions on a keyboard.
                let direction = match key {
                    RemoteKey::Tab => Action::MoveRight,
                    RemoteKey::ShiftTab => Action::MoveLeft,
                    _ => return None,
                };
                if press != Press::Short
                    || !matches!(
                        owner,
                        InputOwner::Overlay(Overlay::AppUpdate | Overlay::AppUpdateNotice)
                    )
                    || keymap.overrides().iter().any(|binding| {
                        binding.key == key
                            && binding.press == press
                            && (binding.context.is_none() || binding.context == Some(ctx))
                    })
                {
                    return None;
                }
                Some(direction)
            });
            let action = if crate::shell::keymap::overridden(ctx, key) {
                action
            } else {
                crate::playback::player_keys::remap(&ui, ctx, key, action)
            };
            if closes_details(ui, keymap, ctx, key, press) {
                return Some((key, press, Action::ShowDetails));
            }
            action.map(|a| (key, press, a))
        }
        Decision::Dropped {
            key,
            press,
            began,
            now,
        } => {
            log::info!(
                "iptv key={} {press:?} dropped: the surface changed from {:?} ({:?}) to {:?} ({:?}) during the hold",
                key.name(),
                began.0,
                began.1,
                now.0,
                now.1
            );
            // Android's own Back follows the release: it must not step
            // back from the surface the press did not begin on either.
            if key == RemoteKey::Back {
                swallow_release(ui);
            }
            None
        }
    }
}

/// A key bound to the program's details over the video closes them as it
/// opened them, whatever it does in the details. Only over full-screen
/// video: details the guide or search opened keep the key's meaning there
/// (Record records).
fn closes_details(
    ui: nsh_core::prelude::Owner,
    keymap: &Keymap,
    ctx: Context,
    key: RemoteKey,
    press: Press,
) -> bool {
    ctx == Context::Menu
        && details_on_top(ui)
        && untracked(|| crate::root::chrome::mode(ui)) == ViewMode::Fullscreen
        && [Context::Player, Context::Controls]
            .into_iter()
            .any(|over| keymap.resolve(over, key, press) == Some(Action::ShowDetails))
}

fn details_on_top(ui: nsh_core::prelude::Owner) -> bool {
    match untracked(|| crate::wiring::navigation::top_overlay(ui)) {
        Some(Overlay::Description) => true,
        Some(Overlay::Menu) => crate::root::menu::is_sports_program_details(ui),
        _ => false,
    }
}

/// A key going down counts as use of the panels and the play bar on
/// screen, as an applied key does (`apply`).
fn keep_controls(ui: nsh_core::prelude::Owner) {
    if crate::root::panels::shown_untracked(ui) != iptv_presentation::panels::Shown::Hidden {
        crate::root::panels::command(ui, crate::root::panels::PanelCommand::Touch);
    }
    if untracked(|| crate::root::play_bar::shows(ui)) {
        crate::root::play_bar::used(ui);
    }
}

/// The release of a key a prompt took or cut short: it is no longer
/// consumed, and a Back that began before the prompt does not let
/// Android's own Back act on its release either.
fn release_consumed(ui: nsh_core::prelude::Owner, nav: &Nav, key: RemoteKey) {
    if nav.unconsume(key) && key == RemoteKey::Back {
        swallow_release(ui);
    }
}

impl PressEnding {
    /// Applies an ended press's effects: the Back guard first, then the
    /// held controls, as each path did by hand before.
    fn apply(self, ui: nsh_core::prelude::Owner) {
        match self.guard {
            Some(GuardStep::Disarm) => {
                crate::root::chrome::apply(ui, crate::root::chrome::ChromeCommand::BackGuardPressed)
            }
            Some(GuardStep::ArmForRelease) => swallow_release(ui),
            None => {}
        }
        if self.release_controls {
            release_controls(ui);
        }
    }
}

/// The held key no longer keeps the card or the play bar: decided,
/// dropped or taken by a prompt.
fn release_controls(ui: nsh_core::prelude::Owner) {
    if crate::root::panels::snapshot_untracked(ui).holding() {
        crate::root::panels::command(ui, crate::root::panels::PanelCommand::ReleaseHold);
    }
    if crate::root::play_bar::holding_untracked(ui) {
        crate::root::play_bar::release_hold(ui);
    }
}

/// Keeps a shown card or play bar until at least `at` (ms).
fn keep_controls_until(ui: nsh_core::prelude::Owner, at: u64) {
    if crate::root::panels::shown_untracked(ui) != iptv_presentation::panels::Shown::Hidden {
        crate::root::panels::command(ui, crate::root::panels::PanelCommand::KeepUntil(at));
    }
    if untracked(|| crate::root::play_bar::shows(ui)) {
        crate::root::play_bar::keep_until(ui, at);
    }
}

fn apply(ui: nsh_core::prelude::Owner, key: RemoteKey, press: Press, action: Action, repeat: bool) {
    // A held key must not reopen a menu, toggle a favorite repeatedly or
    // turn a guide preview into fullscreen. Remapped keys can repeat too.
    if repeat
        && one_shot_action(
            action,
            crate::root::chrome::mode_untracked(ui),
            context(&ui),
            crate::wiring::navigation::top_overlay(ui),
        )
    {
        return;
    }
    if player_actions::transport(ui, key, press, action) {
        return;
    }
    if action != Action::Ignore {
        crate::playback::external_player::cancel_pending(ui);
    }
    if player_actions::auxiliary(ui, action) {
        return;
    }
    if !matches!(action, Action::ChannelUp | Action::ChannelDown) {
        crate::root::player::command(ui, crate::root::player::PlayerCommand::CancelPendingZap);
    }
    crate::playback::browse_playback::activity(ui);
    // Whether the play bar shows as the key comes: turning input to keys
    // below hides one a pointer revealed on a desktop, and Info over it
    // still opens the program's details.
    let bar_shown = action == Action::ShowInfo && untracked(|| crate::root::play_bar::shows(ui));
    // The first key after touch or a pointer starts from a row on screen.
    if crate::root::chrome::input(ui) != Input::Keys {
        if let Some((first, last)) = crate::root::guide::visible_rows(ui) {
            crate::root::guide::command(
                ui,
                crate::root::guide::GuideCommand::AdoptRows { first, last },
            );
        }
        crate::root::chrome::apply(
            ui,
            crate::root::chrome::ChromeCommand::SetInput(Input::Keys),
        );
    }
    // Up and Down may still be moving over the guide's groups
    // (`lists::navigate`); any other key (a zap, a digit, Record, OK) acts
    // on the group the focus is on. After the rows adopted above, which
    // are the list on screen's.
    if !matches!(action, Action::MoveUp | Action::MoveDown | Action::Ignore) {
        crate::guide::lists::settle(ui);
    }
    // Any key while panels show keeps them up.
    crate::root::panels::command(ui, crate::root::panels::PanelCommand::Touch);
    if action == Action::Stop && crate::playback::multiview::picking(ui) {
        crate::playback::multiview::key(ui, action);
        return;
    }
    if modal_actions::apply(
        ui,
        action,
        crate::root::chrome::mode(ui) == ViewMode::Fullscreen,
    ) {
        return;
    }
    if crate::playback::multiview::is_open(ui) {
        crate::playback::multiview::key(ui, action);
        return;
    }
    if number::apply(ui, action) {
        return;
    }
    if player_actions::preview(ui, key, press, action, repeat) {
        return;
    }
    // Any key but Back dismisses the hint card (Back does, as its own step).
    if action != Action::Back && crate::root::guide::focus(ui).hint {
        crate::root::guide::command(ui, crate::root::guide::GuideCommand::ClearHint);
    }
    if !player_actions::controls(ui, key, press, action, repeat, bar_shown) {
        guide_actions::apply(ui, key, action);
    }
}

/// Synthetic native journey: the same Enter dispatch as the registered key handler.
#[cfg(feature = "test-support")]
pub(crate) fn synthetic_enter(ui: nsh_core::prelude::Owner) {
    let nav = Rc::new(RefCell::new(Nav::new()));
    key_event(ui, &nav, RemoteKey::Ok, Phase::Down, None);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[component]
    fn PendingHandoff() -> impl IntoElement {
        let directory = tempfile::tempdir().unwrap();
        let runtime = Rc::new(crate::wiring::runtime_owner::new_runtime(
            directory.path().to_owned(),
        ));
        let ui = crate::wiring::runtime_owner::with_runtime(runtime, || {
            let shared = crate::root::shared::build_shared_store();
            let ui = nsh_core::prelude::Owner::current();
            let chrome = crate::root::chrome::build_chrome_store(ui, shared.settings_facts());
            crate::stores::window::FixtureStores::default()
                .with(chrome)
                .with(crate::root::external_player::build_external_player_store())
                .with(shared)
                .provide();
            ui
        });
        crate::playback::external_player::cancel_pending(ui);
        view()
            .child(text(move || {
                format!("Request {}", crate::root::external_player::request(ui))
            }))
            .child(
                view().label("Repeat select").h(px(40.0)).on_press(move || {
                    apply(ui, RemoteKey::Red, Press::Short, Action::Select, true)
                }),
            )
            .child(
                view()
                    .label("Unrelated touch")
                    .h(px(40.0))
                    .on_press(move || crate::root::chrome::touched(ui)),
            )
    }

    #[test]
    fn ignored_select_repeat_keeps_the_external_handoff_pending() {
        let mut app = crate::test_support::headless::Headless::start(
            nsh_engine::EngineConfig::new(nsh_core::element::Root::of::<PendingHandoff>()),
        )
        .unwrap();
        app.wait_for("text:Request 1").unwrap();
        app.press("label:Repeat select").unwrap();
        assert!(app.screen().matches("text:Request 1").unwrap());
        app.press("label:Unrelated touch").unwrap();
        app.wait_for("text:Request 2").unwrap();
    }

    #[test]
    fn keyboard_menu_and_ok_fire_once_while_held_and_moves_repeat() {
        assert!(!named_key_options(RemoteKey::Menu).repeat, "M: once");
        assert!(!named_key_options(RemoteKey::Ok).repeat, "Enter: once");
        for key in [RemoteKey::Down, RemoteKey::Right, RemoteKey::ChannelUp] {
            assert!(named_key_options(key).repeat, "{key:?}");
        }
    }

    #[test]
    fn update_actions_require_fresh_selects_while_navigation_can_repeat() {
        for overlay in [Overlay::AppUpdate, Overlay::AppUpdateNotice] {
            assert!(one_shot_action(
                Action::Select,
                ViewMode::Guide,
                Context::Editor,
                Some(overlay)
            ));
            assert!(!one_shot_action(
                Action::MoveDown,
                ViewMode::Guide,
                Context::Editor,
                Some(overlay)
            ));
        }
    }
}
