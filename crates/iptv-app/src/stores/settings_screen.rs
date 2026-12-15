//! Feature store for the settings screen (`screens/settings_view.rs`).

mod mappings;
mod vpn;
use vpn::VpnControls;
pub(crate) use vpn::{VpnAction, VpnEditorView};

use iptv_core::sports::mappings::{Entry, Priority, Subject, Target as MappingTarget};
use mappings::{MappingControls, MappingView};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use crate::host::vpn::{ImportResult, VpnCommand, VpnReply, VpnSummary};

use iptv_core::vpn::VpnState;
use iptv_nav::Action;
use iptv_presentation::settings as presentation_settings;
use iptv_runtime::data::Playlist;
use iptv_runtime::model::{GuideStatus, SaveError, SourceId};
use iptv_runtime::parental::SettingsGuard;
use iptv_settings::schema::ValueType;
use iptv_settings::{Section, Settings, Value, keys};
use nsh_core::prelude::*;
pub(crate) use presentation_settings::screen::PlaylistControl;
use presentation_settings::screen::{
    self as settings_screen, Ctx, Editor, Effect, Key, Offer, Page, Pane, Part, PlaylistRow, Row,
    RowId, Screen, Status, grid,
};

use crate::kit::i18n::{tr, trf};
use crate::kit::settings_words::{self as words, PRIVACY_POLICY_URL};
use crate::stores::ports::{
    BoxFuture, KeyboardPort, NoticePort, StoreNotice, TaskPort, guard_playlist_action,
};

/// The pages, in the order the reference shows its settings.
pub(crate) const PAGES: &[Page] = &[
    Page {
        key: "general",
        parts: &[
            Part::Section(Section::General),
            Part::Section(Section::History),
        ],
    },
    Page {
        key: "playlists",
        parts: &[
            Part::Playlists,
            Part::Offered(&[
                "playlists.max_connections",
                "playlists.allow_https_downgrade",
                "playlists.add",
                "playlists.share_library",
                "playlists.import_library",
                "playlists.update_all",
                "playlists.sort",
                "playlists.reorder",
                "playlists.show_all",
                "playlists.manage",
            ]),
        ],
    },
    Page {
        key: "epg",
        parts: &[Part::Section(Section::Epg)],
    },
    Page {
        key: "appearance",
        parts: &[
            Part::Section(Section::Appearance),
            Part::Section(Section::Guide),
            Part::Section(Section::Channels),
            Part::Section(Section::Logos),
        ],
    },
    Page {
        key: "playback",
        parts: &[
            Part::Section(Section::Player),
            Part::Section(Section::Playback),
            Part::Section(Section::Catchup),
        ],
    },
    Page {
        key: "remote",
        parts: &[Part::Section(Section::Remote)],
    },
    Page {
        key: "parental",
        parts: &[Part::Section(Section::Parental)],
    },
    Page {
        key: "other",
        parts: &[
            Part::Section(Section::Search),
            Part::Section(Section::Recordings),
            Part::Section(Section::Vod),
        ],
    },
    Page {
        key: "advanced",
        parts: &[Part::Advanced],
    },
    Page {
        key: "sports",
        parts: &[Part::Section(Section::Sports)],
    },
    Page {
        key: "vpn",
        parts: &[Part::Section(Section::Vpn)],
    },
    Page {
        key: "about",
        parts: &[
            Part::Keys(&["general.about"]),
            Part::Offered(&["general.check_updates"]),
            Part::Keys(&["about.privacy_policy"]),
        ],
    },
];

/// Backup actions triggered from the settings screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BackupCommand {
    ProbePickers,
    Export,
    RequestRestore,
}

/// Playlist actions triggered from the settings screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SettingsPlaylistAction {
    Manage,
    Add,
    Reorder,
    Options(SourceId),
    Delete(SourceId),
    GuideSources(Option<SourceId>),
}

/// Editor mutations dispatched from the settings editors view.
pub(crate) enum EditorAction {
    Cancel,
    Commit,
    Pick(usize),
    Step(i64),
    SetText(String),
    Vpn(VpnAction),
}

/// Which editor overlay is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EditorKind {
    Choice,
    Number,
    Text,
    Confirm,
    VpnLink,
    VpnPhoneSetup,
    VpnServerPicker,
}

/// Row kind for accessibility and layout in `screens/settings_view/view.rs`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SettingsRowKind {
    Heading,
    Playlist {
        id: i64,
        enabled: bool,
        incarnation: Option<String>,
    },
    Switch {
        on: bool,
    },
    Button,
}

/// Projected facts for one row in the settings screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SettingsRowView {
    pub(crate) id: Option<RowId>,
    pub(crate) kind: SettingsRowKind,
    pub(crate) title: String,
    pub(crate) note: String,
    pub(crate) value: String,
    pub(crate) swatch: Option<u32>,
    pub(crate) lit: bool,
}

/// Projected facts for one page tab in the settings screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SettingsPageView {
    pub(crate) key: &'static str,
    pub(crate) lit: bool,
}

/// Projected choice editor state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ChoiceEditorView {
    pub(crate) subject: &'static str,
    pub(crate) focus: usize,
    pub(crate) selected: usize,
    pub(crate) options: Vec<(String, Option<u32>)>,
}

/// Projected number/duration stepper editor state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NumberEditorView {
    pub(crate) subject: &'static str,
    pub(crate) shown: String,
    pub(crate) range: String,
}

/// Projected text editor state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TextEditorView {
    pub(crate) subject: &'static str,
    pub(crate) text: String,
    pub(crate) invalid: bool,
}

/// Projected confirmation dialog state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ConfirmEditorView {
    pub(crate) subject: &'static str,
    pub(crate) question: &'static str,
}

/// Narrow runtime and host port for [`SettingsStore`].
/// The Settings session and VPN flow an async VPN result belongs to.
///
/// Redraws (focus moves, error notes, Extend) keep a ticket valid; closing
/// Settings or opening, closing or replacing the flow retires it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct VpnTicket {
    session: u64,
    flow: u64,
}

pub(crate) trait SettingsPort {
    fn vpn_state(&self) -> VpnState;
    fn vpn_command(&self, cmd: VpnCommand) -> BoxFuture<VpnReply>;
    fn mapping_catalog(&self) -> BoxFuture<Option<Vec<Entry>>>;
    fn set_mapping(
        &self,
        subject: Subject,
        target: MappingTarget,
        priority: Option<Priority>,
    ) -> BoxFuture<bool>;
    fn settings(&self) -> Arc<Settings>;
    fn set_setting(&self, key: &str, value: Value) -> Result<(), SaveError>;
    fn platform_offer(&self, key: &str) -> Offer;
    fn offer_with_vpn(&self, key: &str, summary: Option<&VpnSummary>) -> Offer {
        let offer = self.platform_offer(key);
        if offer != Offer::Active {
            return offer;
        }
        let is_vpn_key = key == "general.vpn" || key.starts_with("vpn.");
        if !is_vpn_key {
            return offer;
        }
        let state = self.vpn_state();
        if state == VpnState::Unavailable {
            // Hide the entire VPN section when the engine isn't in the build.
            return Offer::Hidden;
        }
        let has_profile = state != VpnState::MissingProfile;
        match key {
            "general.vpn" => {
                if has_profile {
                    Offer::Active
                } else {
                    // Never render a misleading disabled switch in the empty state.
                    Offer::Hidden
                }
            }
            "vpn.server" => {
                if has_profile && summary.is_some_and(|s| !s.servers.is_empty()) {
                    Offer::Active
                } else {
                    Offer::Hidden
                }
            }
            "vpn.update_servers" => {
                if has_profile && summary.is_some_and(|s| s.has_subscription) {
                    Offer::Active
                } else {
                    Offer::Hidden
                }
            }
            "vpn.dns" | "vpn.remove" => {
                if has_profile {
                    Offer::Active
                } else {
                    Offer::Hidden
                }
            }
            _ => offer,
        }
    }
    fn playlists(&self) -> Vec<Playlist>;
    fn toggle_playlist_enabled(&self, id: SourceId) -> BoxFuture<Result<(), bool>>;
    fn parental_settings_guard(&self, guard: SettingsGuard<'_>) -> bool;
    fn parental_content_closed(&self);
    fn restore_is_pending(&self) -> bool;
    fn guide_status(&self) -> GuideStatus;
    fn shown_source(&self) -> Option<SourceId>;
    fn shown_sources(&self) -> Vec<SourceId>;
    fn shown_sources_summary(&self) -> Option<(usize, usize, usize)>;
    fn clear_watch_history(&self) -> BoxFuture<bool>;
    fn refresh_watch_order(&self);
    fn update_guide_now(&self, on_done: Box<dyn FnOnce()>) -> bool;
    fn clear_guide_data(&self, on_done: Box<dyn FnOnce(bool)>) -> bool;
    fn switch_all_playlists(&self);
    fn refresh_all_playlists(&self);
    fn open_url(&self, url: &'static str) -> BoxFuture<bool>;
    fn run_diagnostics(&self, create_picker: bool, pacing: Vec<String>);
    fn system_never_matches_frame_rate(&self) -> bool;
    fn is_linux(&self) -> bool;
    fn text_factor(&self) -> f32;
    fn notify_raw(&self, message: &str);
}

/// Callback passed through a conditional parental/settings guard.
pub(crate) type ConditionalGuardedCallback = Rc<dyn Fn(Box<dyn Fn() -> bool>, Box<dyn FnOnce()>)>;
/// Callback opening the parental PIN change flow.
pub(crate) type ChangePinCallback = Rc<dyn Fn(Box<dyn Fn() -> bool>)>;

/// Root-wired hooks for cross-owner actions needed by [`SettingsStore`].
#[derive(Clone)]
pub(crate) struct SettingsHooks {
    pub(crate) mappings_changed: Rc<dyn Fn()>,
    pub(crate) request_parental_settings_if: ConditionalGuardedCallback,
    pub(crate) protected_settings_if: ConditionalGuardedCallback,
    pub(crate) change_pin: ChangePinCallback,
    pub(crate) backup_command: Rc<dyn Fn(BackupCommand)>,
    pub(crate) share_library: Rc<dyn Fn()>,
    pub(crate) import_library: Rc<dyn Fn()>,
    pub(crate) backup_create_picker: Rc<dyn Fn() -> bool>,
    pub(crate) open_updates: Rc<dyn Fn()>,
    pub(crate) open_remote_editor: Rc<dyn Fn()>,
    pub(crate) clear_search_history: Rc<dyn Fn()>,
    pub(crate) show_airplay_setup: Rc<dyn Fn()>,
    pub(crate) airplay_ports: Rc<dyn Fn() -> (u16, u16)>,
    pub(crate) playlist_action: Rc<dyn Fn(SettingsPlaylistAction)>,
    pub(crate) playlist_summary: Rc<dyn Fn(&Playlist) -> String>,
    pub(crate) playlists_task_hint: Rc<dyn Fn() -> Option<&'static str>>,
    pub(crate) reset_watch_history: Rc<dyn Fn()>,
    pub(crate) pacing_so_far: Rc<dyn Fn() -> Vec<String>>,
    pub(crate) format_timestamp: Rc<dyn Fn(i64) -> String>,
}

fn screen_key(action: Action) -> Option<Key> {
    Some(match action {
        Action::MoveUp => Key::Up,
        Action::MoveDown => Key::Down,
        Action::MoveLeft => Key::Left,
        Action::MoveRight => Key::Right,
        Action::Select => Key::Ok,
        Action::Back => Key::Back,
        Action::PageUp | Action::ChannelUp => Key::PageUp,
        Action::PageDown | Action::ChannelDown => Key::PageDown,
        Action::ShowMenu => Key::Menu,
        _ => return None,
    })
}

fn swatch_color(ty: &ValueType, variant: &str) -> Option<u32> {
    let ValueType::Color { palette, .. } = ty else {
        return None;
    };
    let key = |name: &str| crate::theme::palette_key(name);
    match palette.family {
        "accent" => crate::theme::ACCENTS
            .iter()
            .find(|a| key(a.name) == variant)
            .map(|a| a.light),
        _ => crate::theme::BACKGROUNDS
            .iter()
            .find(|b| key(b.name) == variant)
            .map(|b| b.panel),
    }
}

fn confirm_question_for(key: &str, restore_pending: bool) -> &'static str {
    match key {
        "general.restore" if restore_pending => {
            tr("A restore is already scheduled. Next, choose what happens to it.")
        }
        "general.restore" => tr(
            "Patina backups replace all data on restart. TiviMate backups add new playlists now.",
        ),
        "general.send_logs" => tr(
            "Includes the app version, platform, and redacted event log; no playlists, URLs or passwords.",
        ),
        "epg.clear" => tr(
            "The stored programs are deleted. The guide stays empty until it is downloaded again.",
        ),
        "vpn.remove" => tr(
            "Patina will turn off VPN protection, delete your saved server and link from this device, and use your regular connection.",
        ),
        _ => tr("This cannot be undone."),
    }
}

/// Feature store owning the settings screen state and commands.
#[derive(Clone, Copy)]
pub(crate) struct SettingsStore {
    owner: Owner,
    screen: Signal<Option<Screen>>,
    session_epoch: Stored<u64>,
    mapping: Signal<Option<mappings::EditorState>>,
    mapping_version: Signal<u64>,
    vpn_flow: Stored<RefCell<Option<vpn::VpnFlow>>>,
    /// Redraw trigger for the VPN overlay. Never a staleness token: focus
    /// moves and error notes bump it while a flow's async work is pending.
    vpn_version: Signal<u64>,
    /// Identity of the open VPN flow. Changes only when a flow opens, closes
    /// or is replaced; async VPN results compare it through `VpnTicket`.
    vpn_flow_epoch: Stored<u64>,
    vpn_banner_focus: Signal<u8>,
    vpn_summary: Signal<VpnSummary>,
    last_page: Signal<&'static str>,
    revision: Signal<u64>,
    port: Stored<Rc<dyn SettingsPort>>,
    tasks: Stored<Rc<dyn TaskPort>>,
    notices: Stored<Rc<dyn NoticePort>>,
    keyboard: Stored<Rc<dyn KeyboardPort>>,
    hooks: Stored<SettingsHooks>,
}

impl SettingsStore {
    pub(crate) fn new(
        port: impl SettingsPort + 'static,
        tasks: impl TaskPort + 'static,
        notices: impl NoticePort + 'static,
        keyboard: impl KeyboardPort + 'static,
        hooks: SettingsHooks,
    ) -> Self {
        Self {
            owner: Owner::current(),
            screen: signal(None),
            session_epoch: stored(0),
            mapping: signal(None),
            mapping_version: signal(0),
            vpn_flow: stored(RefCell::new(None)),
            vpn_version: signal(0),
            vpn_flow_epoch: stored(0),
            vpn_banner_focus: signal(0),
            vpn_summary: signal(VpnSummary::default()),
            last_page: signal("general"),
            revision: signal(0),
            port: stored(Rc::new(port) as Rc<dyn SettingsPort>),
            tasks: stored(Rc::new(tasks) as Rc<dyn TaskPort>),
            notices: stored(Rc::new(notices) as Rc<dyn NoticePort>),
            keyboard: stored(Rc::new(keyboard) as Rc<dyn KeyboardPort>),
            hooks: stored(hooks),
        }
    }

    fn port(&self) -> Rc<dyn SettingsPort> {
        self.port.with(|p| Rc::clone(p))
    }

    fn tasks(&self) -> Rc<dyn TaskPort> {
        self.tasks.with(|t| Rc::clone(t))
    }

    fn notices(&self) -> Rc<dyn NoticePort> {
        self.notices.with(|n| Rc::clone(n))
    }

    fn keyboard(&self) -> Rc<dyn KeyboardPort> {
        self.keyboard.with(|k| Rc::clone(k))
    }

    fn hooks(&self) -> SettingsHooks {
        self.hooks.with(|h| h.clone())
    }

    fn playlist_rows(&self) -> Vec<PlaylistRow> {
        self.port()
            .playlists()
            .into_iter()
            .map(|p| PlaylistRow {
                id: p.id.0,
                enabled: p.policy.enabled,
            })
            .collect()
    }

    fn editing_text(&self) -> bool {
        if self.vpn_editing_text() {
            return true;
        }
        if self
            .mapping
            .with_untracked(|m| m.as_ref().is_some_and(|m| m.text().is_some()))
        {
            return true;
        }
        self.screen.with_untracked(|s| {
            s.as_ref()
                .is_some_and(|s| matches!(s.editor(), Some(Editor::Text { .. })))
        })
    }

    fn session_epoch(&self) -> u64 {
        self.session_epoch.try_with(|e| *e).unwrap_or(0)
    }

    fn next_session_epoch(&self) -> u64 {
        self.session_epoch
            .try_with(|e| {
                *e = e.wrapping_add(1);
                *e
            })
            .unwrap_or(0)
    }

    fn is_session_current(&self, epoch: u64) -> bool {
        self.owner.is_live()
            && self.is_open_untracked()
            && self.session_epoch.try_with(|e| *e) == Some(epoch)
    }

    fn vpn_ticket(&self) -> VpnTicket {
        VpnTicket {
            session: self.session_epoch(),
            flow: self.vpn_flow_epoch.try_with(|e| *e).unwrap_or(0),
        }
    }

    fn vpn_ticket_current(&self, ticket: VpnTicket) -> bool {
        self.is_session_current(ticket.session)
            && self.vpn_flow_epoch.try_with(|e| *e) == Some(ticket.flow)
    }

    fn offer_for(&self, port: &dyn SettingsPort, key: &str) -> Offer {
        self.vpn_summary
            .with(|summary| port.offer_with_vpn(key, Some(summary)))
    }

    fn apply_effect(&self, effect: Effect) {
        let store = *self;
        let port = self.port();
        let hooks = self.hooks();
        match effect {
            Effect::None => {}
            Effect::Set { key, value } => {
                if port.parental_settings_guard(SettingsGuard::SettingEdit(key)) {
                    let epoch = self.session_epoch();
                    (hooks.protected_settings_if)(
                        Box::new(move || store.is_session_current(epoch)),
                        Box::new(move || {
                            if store.is_session_current(epoch) {
                                store.save_and_notify(key, value);
                            }
                        }),
                    );
                } else {
                    self.save_and_notify(key, value);
                }
            }
            Effect::TogglePlaylist(id) => {
                self.toggle_playlist_visibility(SourceId(id));
            }
            Effect::PlaylistActions(id) | Effect::ConfirmPlaylistDeletion(id) => {
                let epoch = self.session_epoch();
                let playlist_action = Rc::clone(&hooks.playlist_action);
                let action = if matches!(effect, Effect::PlaylistActions(_)) {
                    SettingsPlaylistAction::Options(SourceId(id))
                } else {
                    SettingsPlaylistAction::Delete(SourceId(id))
                };
                let guard = |then| store.guard_session_action(epoch, then);
                guard_playlist_action(
                    SourceId(id),
                    move || port.playlists(),
                    &guard,
                    move || playlist_action(action),
                );
            }
            Effect::Run(key) => self.run(key),
            Effect::Close => self.close(),
        }
    }

    fn save_and_notify(&self, key: &'static str, value: Value) {
        let port = self.port();
        let enabling_linux_airplay =
            port.is_linux() && key == keys::AIRPLAY_CASTING.as_str() && value == Value::Bool(true);
        match port.set_setting(key, value) {
            Ok(()) if enabling_linux_airplay => (self.hooks().show_airplay_setup)(),
            Ok(()) => {}
            Err(error) => self.notify_setting_error(error),
        }
    }

    pub(crate) fn notify_setting_error(&self, error: SaveError) {
        self.port().notify_raw(&words::save_error(&error));
    }

    pub(crate) fn on_external_changed(&self) {
        self.revision.update(|r| *r = r.wrapping_add(1));
    }

    pub(crate) fn refresh_screen(&self) {
        if !self.screen.with_untracked(Option::is_some) {
            return;
        }
        let typing = self.editing_text();
        let port = self.port();
        let settings = port.settings();
        let offer = |key: &str| self.offer_for(&*port, key);
        let ctx = Ctx {
            settings: &settings,
            offer: &offer,
        };
        self.screen.update(|s| {
            if let Some(s) = s {
                s.refresh(&ctx);
            }
        });
        if typing && !self.editing_text() {
            self.keyboard().dismiss_keyboard();
        }
    }

    pub(crate) fn playlists_changed(&self) {
        if !self.screen.with_untracked(Option::is_some) {
            return;
        }
        if self.mapping.with_untracked(Option::is_some) {
            if self.editing_text() {
                self.keyboard().dismiss_keyboard();
            }
            self.mapping.set(None);
        }
        let rows = self.playlist_rows();
        let port = self.port();
        let settings = port.settings();
        let offer = |key: &str| self.offer_for(&*port, key);
        let ctx = Ctx {
            settings: &settings,
            offer: &offer,
        };
        self.screen.update(|s| {
            if let Some(s) = s {
                s.set_playlists(rows);
                s.refresh(&ctx);
            }
        });
        self.on_external_changed();
    }

    pub(crate) fn is_open(&self) -> bool {
        self.screen.with(Option::is_some)
    }

    pub(crate) fn is_open_untracked(&self) -> bool {
        self.screen.with_untracked(Option::is_some)
    }

    pub(crate) fn open(&self) {
        let port = self.port();
        if port.parental_settings_guard(SettingsGuard::SettingsArea) {
            let store = *self;
            (self.hooks().request_parental_settings_if)(
                Box::new(|| true),
                Box::new(move || store.open()),
            );
            return;
        }
        if !self.is_open() {
            self.next_session_epoch();
            (self.hooks().backup_command)(BackupCommand::ProbePickers);
            let settings = port.settings();
            let offer = |key: &str| self.offer_for(&*port, key);
            let ctx = Ctx {
                settings: &settings,
                offer: &offer,
            };
            let mut screen = Screen::opened(PAGES, self.last_page.get_untracked(), &ctx);
            screen.set_playlists(self.playlist_rows());
            self.screen.set(Some(screen));
            self.refresh_vpn_summary();
            log::info!("iptv settings: open");
        }
    }

    pub(crate) fn close(&self) {
        self.port().parental_content_closed();
        if let Some(page) = self
            .screen
            .with_untracked(|s| s.as_ref().map(|s| s.page().key))
        {
            self.last_page.set(page);
        }
        let typing = self.editing_text();
        if self.screen.with_untracked(Option::is_some) {
            log::info!("iptv settings: close");
        }
        self.next_session_epoch();
        self.clear_vpn_flow();
        self.mapping.set(None);
        self.screen.set(None);
        if typing {
            self.keyboard().dismiss_keyboard();
        }
    }

    fn toggle_playlist_visibility(&self, id: SourceId) {
        let store = *self;
        let epoch = self.session_epoch();
        let port = self.port();
        let guard = |then| store.guard_session_action(epoch, then);
        guard_playlist_action(
            id,
            move || port.playlists(),
            &guard,
            move || {
                if !store.owner.is_live() {
                    return;
                }
                let port = store.port();
                let notices = store.notices();
                let owner = store.owner;
                let fut = port.toggle_playlist_enabled(id);
                store.tasks().spawn(Box::pin(async move {
                    if let Err(locked) = fut.await {
                        if locked {
                            if owner.is_live() {
                                store.notify_setting_error(SaveError::ParentalLocked);
                            }
                        } else {
                            notices.notify(StoreNotice::ChangeSaveFailed);
                        }
                    }
                    if owner.is_live() {
                        store.playlists_changed();
                    }
                }));
            },
        );
    }

    pub(crate) fn key(&self, action: Action) -> bool {
        let Some(key) = screen_key(action) else {
            return self.is_open();
        };
        if !self.is_open() {
            return self.vpn_banner_key(key);
        }
        if self.vpn_flow_active() {
            self.vpn_key(key);
            return true;
        }
        if self.mapping.with_untracked(Option::is_some) {
            self.mapping_key(key, None);
            return true;
        }
        let typing = self.editing_text();
        let mut effect = Effect::None;
        let port = self.port();
        let settings = port.settings();
        let offer = |key: &str| self.offer_for(&*port, key);
        let ctx = Ctx {
            settings: &settings,
            offer: &offer,
        };
        self.screen.update(|s| {
            if let Some(s) = s {
                effect = s.key(key, &ctx);
            }
        });
        if typing && !self.editing_text() {
            self.keyboard().dismiss_keyboard();
        }
        self.apply_effect(effect);
        true
    }

    pub(crate) fn back(&self) -> bool {
        self.key(Action::Back);
        true
    }

    pub(crate) fn tap_page(&self, index: usize) {
        self.mapping.set(None);
        self.screen.update(|s| {
            if let Some(s) = s {
                s.tap_page(index);
            }
        });
    }

    // The source may have changed before the settings observer runs.
    // The existing settings guard checks again after any PIN prompt.
    fn current_row_id(&self, row: &SettingsRowView) -> Option<RowId> {
        let id = row.id?;
        if let RowId::Playlist(source) = id {
            let SettingsRowKind::Playlist {
                incarnation: Some(incarnation),
                ..
            } = &row.kind
            else {
                return None;
            };
            if !self
                .port()
                .playlists()
                .iter()
                .any(|pl| pl.id.0 == source && pl.incarnation == *incarnation)
            {
                return None;
            }
        }
        Some(id)
    }

    pub(crate) fn press_row(&self, row: &SettingsRowView, control: Option<PlaylistControl>) {
        let Some(id) = self.current_row_id(row) else {
            return;
        };
        match (id, control) {
            (RowId::Playlist(source), Some(control)) => self.tap_playlist_control(source, control),
            (_, None) => self.tap_row(id),
            _ => {}
        }
    }

    pub(crate) fn tap_row(&self, id: RowId) {
        if let RowId::Mapping(row) = id {
            self.mapping_key(Key::Ok, Some(row));
            return;
        }
        let typing = self.editing_text();
        let mut effect = Effect::None;
        let port = self.port();
        let settings = port.settings();
        let offer = |key: &str| self.offer_for(&*port, key);
        let ctx = Ctx {
            settings: &settings,
            offer: &offer,
        };
        self.screen.update(|s| {
            if let Some(s) = s {
                effect = s.tap(id, &ctx);
            }
        });
        if typing && !self.editing_text() {
            self.keyboard().dismiss_keyboard();
        }
        self.apply_effect(effect);
    }

    pub(crate) fn hold_row(&self, row: &SettingsRowView) {
        let Some(id) = self.current_row_id(row) else {
            return;
        };
        let mut effect = Effect::None;
        let port = self.port();
        let settings = port.settings();
        let offer = |key: &str| self.offer_for(&*port, key);
        let ctx = Ctx {
            settings: &settings,
            offer: &offer,
        };
        self.screen.update(|s| {
            if let Some(s) = s {
                effect = s.hold_row(id, &ctx);
            }
        });
        self.apply_effect(effect);
    }

    fn tap_playlist_control(&self, id: i64, control: PlaylistControl) {
        let mut effect = Effect::None;
        let port = self.port();
        let settings = port.settings();
        let offer = |key: &str| self.offer_for(&*port, key);
        let ctx = Ctx {
            settings: &settings,
            offer: &offer,
        };
        self.screen.update(|screen| {
            if let Some(screen) = screen {
                effect = screen.tap_playlist_control(id, control, &ctx);
            }
        });
        self.apply_effect(effect);
    }

    pub(crate) fn editor_action(&self, action: EditorAction) {
        if let EditorAction::Vpn(vpn_action) = action {
            self.vpn_action_inner(vpn_action);
            return;
        }
        if self.mapping.with_untracked(Option::is_some) {
            self.mapping_text(action);
            return;
        }
        let typing = self.editing_text();
        let mut effect = Effect::None;
        self.screen.update(|s| {
            if let Some(s) = s {
                match action {
                    EditorAction::Cancel => s.cancel(),
                    EditorAction::Commit => effect = s.commit(),
                    EditorAction::Pick(i) => effect = s.pick(i),
                    EditorAction::Step(by) => s.step(by),
                    EditorAction::SetText(ref text) => s.set_text(text),
                    EditorAction::Vpn(_) => {}
                }
            }
        });
        if typing && !self.editing_text() {
            self.keyboard().dismiss_keyboard();
        }
        self.apply_effect(effect);
    }

    pub(crate) fn focused_playlist(&self) -> Option<(i64, PlaylistControl)> {
        self.screen
            .with(|s| s.as_ref().and_then(Screen::focused_playlist_control))
    }

    pub(crate) fn pages_view(&self) -> (Vec<SettingsPageView>, Option<usize>, bool) {
        self.revision.get();
        let port = self.port();
        let settings = port.settings();
        let offer = |key: &str| self.offer_for(&*port, key);
        let ctx = Ctx {
            settings: &settings,
            offer: &offer,
        };
        self.screen.with(|s| {
            let Some(s) = s.as_ref() else {
                return (Vec::new(), None, false);
            };
            let pages = s
                .pages()
                .iter()
                .map(|p| {
                    let lit = settings_screen::rows(p, &ctx).iter().any(|r| {
                        r.key().is_some()
                            && matches!(ctx.status(r), Status::Active | Status::ReadOnly)
                    });
                    SettingsPageView { key: p.key, lit }
                })
                .collect();
            let pane_focused = s.pane() == Pane::Pages && s.editor().is_none();
            (pages, Some(s.page_index()), pane_focused)
        })
    }

    pub(crate) fn current_page_key(&self) -> Option<&'static str> {
        self.screen.with(|s| s.as_ref().map(|s| s.page().key))
    }

    pub(crate) fn focused_row(&self) -> Option<(RowId, Option<PlaylistControl>)> {
        if let Some(id) = self.mapping.with(|m| m.as_ref().and_then(|m| m.focused())) {
            return Some((id, None));
        }
        self.screen.with(|s| {
            s.as_ref().and_then(|s| {
                (s.pane() == Pane::Rows && s.editor().is_none())
                    .then(|| s.focus_id())
                    .flatten()
                    .map(|id| (id, s.focused_playlist_control().map(|(_, control)| control)))
            })
        })
    }

    pub(crate) fn rows_view(&self) -> Vec<SettingsRowView> {
        if let Some(rows) = self.mapping.with(|m| m.as_ref().map(|m| m.rows())) {
            return rows;
        }
        self.revision.get();
        let port = self.port();
        let hooks = self.hooks();
        let settings = port.settings();
        let offer = |key: &str| self.offer_for(&*port, key);
        let ctx = Ctx {
            settings: &settings,
            offer: &offer,
        };
        let playlists = port.playlists();
        let raw_rows = self
            .screen
            .with(|s| s.as_ref().map(|s| s.rows(&ctx)))
            .unwrap_or_default();
        raw_rows
            .into_iter()
            .map(|r| {
                let status = ctx.status(&r);
                let lit = matches!(status, Status::Active | Status::ReadOnly);
                let id = r.id();
                match r {
                    Row::Heading {
                        section,
                        subsection,
                    } => SettingsRowView {
                        id,
                        kind: SettingsRowKind::Heading,
                        title: words::heading(section, subsection).to_owned(),
                        note: String::new(),
                        value: String::new(),
                        swatch: None,
                        lit,
                    },
                    Row::Playlist(p) => {
                        let pl = playlists.iter().find(|pl| pl.id.0 == p.id);
                        SettingsRowView {
                            id,
                            kind: SettingsRowKind::Playlist {
                                id: p.id,
                                enabled: p.enabled,
                                incarnation: pl.map(|pl| pl.incarnation.clone()),
                            },
                            title: pl.map(|pl| pl.name.clone()).unwrap_or_default(),
                            note: pl
                                .map(|pl| (hooks.playlist_summary)(pl))
                                .unwrap_or_default(),
                            value: String::new(),
                            swatch: None,
                            lit: true,
                        }
                    }
                    Row::Setting(s) => {
                        let val = settings.get(s.key).unwrap_or_else(|_| s.default_value());
                        let swatch = match &val {
                            Value::Color(v) => swatch_color(&s.ty, v),
                            _ => None,
                        };
                        let kind = if matches!(s.ty, ValueType::Bool { .. }) {
                            SettingsRowKind::Switch {
                                on: val == Value::Bool(true),
                            }
                        } else {
                            SettingsRowKind::Button
                        };
                        let note = match status {
                            Status::Active
                                if s.key == keys::AFR.as_str()
                                    && port.system_never_matches_frame_rate() =>
                            {
                                tr("Turned off in the TV's display settings").to_owned()
                            }
                            Status::NotYet => tr("Not available yet").to_owned(),
                            Status::Later => tr("In a later version").to_owned(),
                            Status::Active if s.flags.requires_restart => {
                                tr("Takes effect after a restart").to_owned()
                            }
                            _ => String::new(),
                        };
                        SettingsRowView {
                            id,
                            kind,
                            title: words::label(s.key).to_owned(),
                            note,
                            value: words::value(s, &val),
                            swatch,
                            lit,
                        }
                    }
                    Row::Command(c) if c.key == "general.vpn" => {
                        let state = port.vpn_state();
                        let summary = self.vpn_summary.get();
                        let on = state.enabled();
                        let server_note = summary
                            .server_label
                            .as_deref()
                            .or(summary.protocol)
                            .unwrap_or("");
                        let note = match state {
                            VpnState::Unavailable => tr("Not available yet").to_owned(),
                            VpnState::MissingProfile => tr("VPN profile required").to_owned(),
                            VpnState::Off => {
                                if server_note.is_empty() {
                                    String::new()
                                } else {
                                    trf("Ready · {server}", &[("server", server_note.into())])
                                }
                            }
                            VpnState::Connecting => tr("Connecting…").to_owned(),
                            VpnState::Connected => {
                                if server_note.is_empty() {
                                    tr("VPN connected").to_owned()
                                } else {
                                    trf("Connected · {server}", &[("server", server_note.into())])
                                }
                            }
                            VpnState::Blocked => {
                                tr("VPN disconnected. Traffic is paused to prevent leaks.")
                                    .to_owned()
                            }
                        };
                        let value = match state {
                            VpnState::Connected => tr("✓ Connected"),
                            VpnState::Connecting => tr("Connecting…"),
                            VpnState::Blocked => tr("✕ Blocked"),
                            _ => tr("Off"),
                        }
                        .to_owned();
                        SettingsRowView {
                            id,
                            kind: SettingsRowKind::Switch { on },
                            title: words::label(c.key).to_owned(),
                            note,
                            value,
                            swatch: None,
                            lit,
                        }
                    }
                    Row::Command(c) if c.key == "vpn.server" => {
                        let summary = self.vpn_summary.get();
                        let value = match (&summary.server_label, summary.servers.len()) {
                            (Some(label), n) if n > 1 => format!("{label} ({n})"),
                            (Some(label), _) => label.clone(),
                            _ => String::new(),
                        };
                        SettingsRowView {
                            id,
                            kind: SettingsRowKind::Button,
                            title: words::label(c.key).to_owned(),
                            note: String::new(),
                            value,
                            swatch: None,
                            lit,
                        }
                    }
                    Row::Command(c) if c.key == "vpn.dns" => {
                        let summary = self.vpn_summary.get();
                        let value = match summary.dns {
                            Some(ip) if summary.dns_from_config => {
                                let ip_str = ip.to_string();
                                trf("{ip} (config)", &[("ip", ip_str.as_str().into())])
                            }
                            Some(ip) => ip.to_string(),
                            None => "1.1.1.1".to_owned(),
                        };
                        SettingsRowView {
                            id,
                            kind: SettingsRowKind::Button,
                            title: words::label(c.key).to_owned(),
                            note: tr("Routed inside the VPN tunnel").to_owned(),
                            value,
                            swatch: None,
                            lit,
                        }
                    }
                    Row::Command(c) => {
                        let note = match status {
                            Status::NotYet => tr("Not available yet").to_owned(),
                            Status::Later => tr("In a later version").to_owned(),
                            Status::Active if c.key == "general.restore" => {
                                tr("Patina / TiviMate").to_owned()
                            }
                            Status::Active if c.requires_restart => {
                                tr("Takes effect after a restart").to_owned()
                            }
                            _ => String::new(),
                        };
                        SettingsRowView {
                            id,
                            kind: SettingsRowKind::Button,
                            title: words::label(c.key).to_owned(),
                            note,
                            value: self.command_value(c.key),
                            swatch: None,
                            lit,
                        }
                    }
                }
            })
            .collect()
    }

    pub(crate) fn shown_pages(&self) -> Vec<&'static str> {
        self.revision.get();
        let port = self.port();
        let settings = port.settings();
        let offer = |key: &str| self.offer_for(&*port, key);
        let ctx = Ctx {
            settings: &settings,
            offer: &offer,
        };
        PAGES
            .iter()
            .filter(|page| {
                settings_screen::rows(page, &ctx)
                    .iter()
                    .any(|row| row.key().is_some())
            })
            .map(|page| page.key)
            .collect()
    }

    fn editor_kind_inner(&self) -> Option<EditorKind> {
        self.vpn_version.get();
        if let Some(kind) = self.vpn_flow.with(|f| match &*f.borrow() {
            Some(vpn::VpnFlow::EnterLink { .. }) => Some(EditorKind::VpnLink),
            Some(vpn::VpnFlow::PhoneSetup { .. }) => Some(EditorKind::VpnPhoneSetup),
            Some(vpn::VpnFlow::ServerPicker { .. } | vpn::VpnFlow::DnsPicker { .. }) => {
                Some(EditorKind::VpnServerPicker)
            }
            None => None,
        }) {
            return Some(kind);
        }
        if self
            .mapping
            .with(|m| m.as_ref().is_some_and(|m| m.text().is_some()))
        {
            return Some(EditorKind::Text);
        }
        self.screen.with(|s| {
            s.as_ref().and_then(|s| {
                s.editor().map(|e| match e {
                    Editor::Choice { .. } => EditorKind::Choice,
                    Editor::Number { .. } => EditorKind::Number,
                    Editor::Text { .. } => EditorKind::Text,
                    Editor::Confirm { .. } => EditorKind::Confirm,
                })
            })
        })
    }

    pub(crate) fn vpn_overlay(&self) -> (Option<EditorKind>, Option<u8>, Option<VpnEditorView>) {
        let ui = self.vpn_ui_inner();
        (self.editor_kind_inner(), ui.blocked, ui.editor)
    }

    pub(crate) fn choice_editor(&self) -> Option<ChoiceEditorView> {
        self.screen.with(|s| {
            let e = s.as_ref()?.editor()?;
            let Editor::Choice {
                focus, selected, ..
            } = e
            else {
                return None;
            };
            let setting = e.setting()?;
            let choices = setting.ty.editor_choices()?;
            let options = choices
                .variants
                .iter()
                .map(|v| {
                    (
                        words::choice(choices.family, v).to_owned(),
                        swatch_color(&setting.ty, v),
                    )
                })
                .collect();
            Some(ChoiceEditorView {
                subject: words::label(e.key()),
                focus: *focus,
                selected: *selected,
                options,
            })
        })
    }

    pub(crate) fn number_editor(&self) -> Option<NumberEditorView> {
        self.screen.with(|s| {
            let e = s.as_ref()?.editor()?;
            let Editor::Number { setting, value } = e else {
                return None;
            };
            let val = match setting.ty {
                ValueType::Int { .. } => Value::Int(*value),
                _ => Value::Duration(*value),
            };
            let shown = words::value(setting, &val);
            let range = grid(&setting.ty).map_or(String::new(), |(min, max, step)| {
                trf(
                    "From {min} to {max}, in steps of {step}",
                    &[
                        ("min", (&words::amount(&setting.ty, min)).into()),
                        ("max", (&words::amount(&setting.ty, max)).into()),
                        ("step", (&words::amount(&setting.ty, step)).into()),
                    ],
                )
            });
            Some(NumberEditorView {
                subject: words::label(e.key()),
                shown,
                range,
            })
        })
    }

    pub(crate) fn text_editor(&self) -> Option<TextEditorView> {
        if let Some(text) = self.mapping.with(|m| m.as_ref()?.text().map(str::to_owned)) {
            return Some(TextEditorView {
                subject: tr("Search"),
                text,
                invalid: false,
            });
        }
        self.screen.with(|s| {
            let e = s.as_ref()?.editor()?;
            let Editor::Text { text, invalid, .. } = e else {
                return None;
            };
            Some(TextEditorView {
                subject: words::label(e.key()),
                text: text.clone(),
                invalid: *invalid,
            })
        })
    }

    pub(crate) fn confirm_editor(&self) -> Option<ConfirmEditorView> {
        let pending = self.port().restore_is_pending();
        self.screen.with(|s| {
            let e = s.as_ref()?.editor()?;
            let Editor::Confirm { .. } = e else {
                return None;
            };
            Some(ConfirmEditorView {
                subject: words::label(e.key()),
                question: confirm_question_for(e.key(), pending),
            })
        })
    }

    pub(crate) fn footer_text(&self) -> String {
        if let Some(text) = self.mapping.with(|m| m.as_ref().map(|m| m.footer())) {
            return text;
        }
        self.revision.get();
        let port = self.port();
        let hooks = self.hooks();
        let settings = port.settings();
        let offer = |key: &str| self.offer_for(&*port, key);
        let ctx = Ctx {
            settings: &settings,
            offer: &offer,
        };
        self.screen
            .with(|s| {
                let s = s.as_ref()?;
                Some(match s.focused_row(&ctx) {
                    Some(Row::Setting(st))
                        if port.is_linux() && st.key == keys::AIRPLAY_CASTING.as_str() =>
                    {
                        let (tcp, udp) = (hooks.airplay_ports)();
                        trf(
                            "Show AirPlay receivers alongside Chromecast. By default, this computer's firewall must allow TCP {tcp} and UDP {udp} from your TV or AirPlay device.",
                            &[
                                ("tcp", tcp.to_string().as_str().into()),
                                ("udp", udp.to_string().as_str().into()),
                            ],
                        )
                    }
                    Some(Row::Setting(st)) => tr(st.summary).replace('`', ""),
                    Some(Row::Command(c)) => words::description(c.key)
                        .unwrap_or_else(|| tr(c.summary))
                        .to_owned(),
                    _ => {
                        let rows = settings_screen::rows(s.page(), &ctx);
                        let keyed = rows.iter().filter(|r| r.key().is_some());
                        let active = keyed
                            .clone()
                            .filter(|r| ctx.status(r) == Status::Active)
                            .count();
                        let all = keyed.count();
                        match (active, all) {
                            (_, 0) | (0, 1) => String::new(),
                            (0, all) => trf(
                                "{count, plural, one {# setting here, not available yet} \
                                 other {# settings here, none available yet}}",
                                &[("count", all.into())],
                            ),
                            (active, all) => trf(
                                "{active} of {all} settings here can be changed now",
                                &[("active", active.into()), ("all", all.into())],
                            ),
                        }
                    }
                })
            })
            .unwrap_or_default()
    }

    pub(crate) fn hint(&self, keys_shown: bool) -> &'static str {
        if let Some(hint) = (self.hooks().playlists_task_hint)() {
            return hint;
        }
        if !keys_shown {
            return tr("Tap a page, then a setting to change it");
        }
        let at = self
            .screen
            .with(|s| s.as_ref().map(|s| (s.pane(), s.editor().cloned())))
            .unwrap_or((Pane::Pages, None));
        match at {
            (_, Some(Editor::Choice { .. })) => tr("▲▼ choose   OK keep   Back cancel"),
            (_, Some(Editor::Number { .. })) => tr("◀▶ change   OK keep   Back cancel"),
            (_, Some(Editor::Text { .. })) => tr("Type, then OK to keep   Back cancel"),
            (_, Some(Editor::Confirm { .. })) => tr("OK go ahead   Back cancel"),
            (Pane::Pages, None) => tr("▲▼ page   ▶ OK its settings   Back close"),
            (Pane::Rows, None) if self.focused_playlist().is_some() => {
                tr("▲▼ move   ◀▶ playlist controls   OK select   Back pages")
            }
            (Pane::Rows, None) => tr("▲▼ move   OK change   ◀ Back pages"),
        }
    }

    pub(crate) fn text_factor(&self) -> f32 {
        self.revision.get();
        self.port().text_factor()
    }

    fn command_value(&self, key: &str) -> String {
        let port = self.port();
        match key {
            "general.restore" if port.restore_is_pending() => {
                tr("Scheduled for next launch").to_owned()
            }
            "epg.update_now" => match port.guide_status() {
                GuideStatus::NoSource => tr("No playlist").to_owned(),
                GuideStatus::Updating => tr("Updating…").to_owned(),
                GuideStatus::Empty => tr("Not downloaded").to_owned(),
                GuideStatus::Updated { at, channels } => trf(
                    "{count, plural, one {Updated {when} · # channel} \
                     other {Updated {when} · # channels}}",
                    &[
                        ("when", (&(self.hooks().format_timestamp)(at)).into()),
                        ("count", channels.into()),
                    ],
                ),
                GuideStatus::Failed { at, .. } => trf(
                    "Failed {when}",
                    &[("when", (&(self.hooks().format_timestamp)(at)).into())],
                ),
            },
            "epg.manage_sources" => match port.shown_sources_summary() {
                None => tr("No enabled playlist").to_owned(),
                Some((all, on, failed)) => {
                    let mut value = match (all, on) {
                        (0, _) => tr("None").to_owned(),
                        (all, on) if on == all => trf(
                            "{count, plural, one {# source} other {# sources}}",
                            &[("count", all.into())],
                        ),
                        (all, on) => trf(
                            "{on} of {all} on",
                            &[("on", on.into()), ("all", all.into())],
                        ),
                    };
                    if failed > 0 {
                        let failed = trf("{count} failed", &[("count", failed.into())]);
                        value = format!("{value} · {failed}");
                    }
                    value
                }
            },
            "remote.customize" => {
                let setting = iptv_settings::catalog::setting(keys::KEY_OVERRIDES.as_str());
                setting.map_or_else(String::new, |setting| {
                    let value = port
                        .settings()
                        .get(setting.key)
                        .unwrap_or_else(|_| setting.default_value());
                    words::value(setting, &value)
                })
            }
            "general.about" => format!("v{}({})", env!("CARGO_PKG_VERSION"), env!("IPTV_GIT_HASH")),
            _ => String::new(),
        }
    }

    fn needs_settings_pin(&self) -> bool {
        self.port()
            .parental_settings_guard(SettingsGuard::SettingsArea)
    }

    fn guard_session_action(&self, epoch: u64, then: Box<dyn FnOnce()>) {
        let store = *self;
        if self.needs_settings_pin() {
            (self.hooks().protected_settings_if)(
                Box::new(move || store.is_session_current(epoch)),
                Box::new(move || {
                    if store.is_session_current(epoch) {
                        then();
                    }
                }),
            );
        } else if self.is_session_current(epoch) {
            then();
        }
    }

    fn run_vpn_toggle(&self, enable: bool, epoch: u64) {
        if !self.is_session_current(epoch) {
            return;
        }
        let port = self.port();
        let state = port.vpn_state();
        if state == VpnState::Unavailable {
            return;
        }
        if state == VpnState::MissingProfile {
            port.notify_raw(tr("VPN profile required"));
            return;
        }
        let store = *self;
        if self.needs_settings_pin() {
            (self.hooks().protected_settings_if)(
                Box::new(move || store.is_session_current(epoch)),
                Box::new(move || store.run_vpn_toggle(enable, epoch)),
            );
            return;
        }
        let task = port.vpn_command(VpnCommand::SetEnabled(enable));
        let port = Rc::clone(&port);
        self.tasks().spawn(Box::pin(async move {
            let VpnReply::State(state) = task.await else {
                return;
            };
            if store.owner.is_live() {
                if state == VpnState::MissingProfile {
                    port.notify_raw(tr("VPN profile required"));
                }
                store.on_external_changed();
                store.refresh_vpn_summary();
            }
        }));
    }

    fn shown_source_targets(&self) -> Option<Vec<(SourceId, String)>> {
        let port = self.port();
        let shown = port.shown_sources();
        let playlists = port.playlists();
        let mut targets = Vec::with_capacity(shown.len());
        for id in shown {
            let playlist = playlists.iter().find(|p| p.id == id)?;
            targets.push((id, playlist.incarnation.clone()));
        }
        targets.sort_by_key(|(id, _)| id.0);
        Some(targets)
    }

    fn run_epg_action(
        &self,
        key: &'static str,
        epoch: u64,
        targets: Option<Vec<(SourceId, String)>>,
    ) {
        if !self.is_session_current(epoch) {
            return;
        }
        let Some(expected) = targets else {
            return;
        };
        if self.shown_source_targets().as_ref() != Some(&expected) {
            return;
        }
        let store = *self;
        if self.needs_settings_pin() {
            let expected_current = expected.clone();
            (self.hooks().protected_settings_if)(
                Box::new(move || {
                    store.is_session_current(epoch)
                        && store.shown_source_targets().as_ref() == Some(&expected_current)
                }),
                Box::new(move || store.run_epg_action(key, epoch, Some(expected))),
            );
            return;
        }
        let port = self.port();
        let owner = self.owner;
        match key {
            "epg.update_now" => {
                if port.update_guide_now(Box::new(move || {
                    if owner.is_live() {
                        store.on_external_changed();
                    }
                })) {
                    self.on_external_changed();
                } else {
                    port.notify_raw(tr("This playlist has no guide source switched on"));
                }
            }
            "epg.clear" => {
                let notices = self.notices();
                let cleared = port.clear_guide_data(Box::new(move |deleted| {
                    notices.notify(if deleted {
                        StoreNotice::GuideDataDeleted
                    } else {
                        StoreNotice::GuideDataDeleteFailed
                    });
                    if owner.is_live() {
                        store.on_external_changed();
                    }
                }));
                if !cleared {
                    self.notices().notify(StoreNotice::NoPlaylistOnScreen);
                }
            }
            _ => {}
        }
    }

    fn run(&self, key: &'static str) {
        let epoch = self.session_epoch();
        if key == "general.vpn" {
            let state = self.port().vpn_state();
            if state == VpnState::Unavailable {
                return;
            }
            if state == VpnState::MissingProfile {
                self.port().notify_raw(tr("VPN profile required"));
                return;
            }
            self.run_vpn_toggle(!state.enabled(), epoch);
            return;
        }
        if matches!(key, "epg.clear" | "epg.update_now") {
            let targets = self.shown_source_targets();
            self.run_epg_action(key, epoch, targets);
            return;
        }
        self.run_in_session(key, epoch);
    }

    fn run_in_session(&self, key: &'static str, epoch: u64) {
        if !self.is_session_current(epoch) {
            return;
        }
        let port = self.port();
        let hooks = self.hooks();
        let store = *self;
        if key != "parental.change_pin" && self.needs_settings_pin() {
            (hooks.protected_settings_if)(
                Box::new(move || store.is_session_current(epoch)),
                Box::new(move || store.run_in_session(key, epoch)),
            );
            return;
        }
        match key {
            "vpn.server" => self.open_vpn_server_picker_cached(),
            "vpn.update_servers" => {
                let task = port.vpn_command(VpnCommand::UpdateServers);
                self.tasks().spawn(Box::pin(async move {
                    if matches!(task.await, VpnReply::Ok(true)) && store.owner.is_live() {
                        store.refresh_vpn_summary();
                    }
                }));
            }
            "vpn.dns" => self.open_vpn_dns_picker(),
            "vpn.setup_phone" => self.open_vpn_phone_setup(),
            "vpn.enter_link" => self.open_vpn_enter_link(false),
            "vpn.paste" | "vpn.scan_qr" | "vpn.import_file" => {
                let cmd = match key {
                    "vpn.paste" => VpnCommand::PasteClipboard,
                    "vpn.scan_qr" => VpnCommand::ScanQr,
                    _ => VpnCommand::ImportFile,
                };
                let task = port.vpn_command(cmd);
                let port = Rc::clone(&port);
                let ticket = self.vpn_ticket();
                self.tasks().spawn(Box::pin(async move {
                    let VpnReply::Import(result) = task.await else {
                        return;
                    };
                    if !store.vpn_ticket_current(ticket) {
                        return;
                    }
                    match result {
                        ImportResult::Ready(pending) => {
                            store.present_pending_import(pending);
                        }
                        ImportResult::Failed(msg) => {
                            port.notify_raw(&msg);
                        }
                        ImportResult::Canceled => {}
                    }
                }));
            }
            "vpn.device_transfer" => {
                let open = Rc::clone(&hooks.import_library);
                (hooks.request_parental_settings_if)(
                    Box::new(move || store.is_session_current(epoch)),
                    Box::new(move || {
                        if store.is_session_current(epoch) {
                            open();
                        }
                    }),
                );
            }
            "vpn.remove" => {
                let task = port.vpn_command(VpnCommand::RemoveProfile);
                self.tasks().spawn(Box::pin(async move {
                    if matches!(task.await, VpnReply::Ok(true)) && store.owner.is_live() {
                        store.refresh_vpn_summary();
                    }
                }));
            }
            "sports.mappings" => self.open_mappings(),
            "history.clear" => {
                (hooks.reset_watch_history)();
                let saved = port.clear_watch_history();
                let port_done = Rc::clone(&port);
                let notices = self.notices();
                self.tasks().spawn(Box::pin(async move {
                    if saved.await {
                        port_done.refresh_watch_order();
                    } else {
                        notices.notify(StoreNotice::RecentChannelChangesSaveFailed);
                    }
                }));
            }
            "search.clear_history" => (hooks.clear_search_history)(),
            "parental.change_pin" => {
                (hooks.change_pin)(Box::new(move || store.is_session_current(epoch)));
            }
            "general.check_updates" => (hooks.open_updates)(),
            "about.privacy_policy" => {
                let opened = port.open_url(PRIVACY_POLICY_URL);
                let port_done = Rc::clone(&port);
                self.tasks().spawn(Box::pin(async move {
                    if !opened.await {
                        port_done.notify_raw(PRIVACY_POLICY_URL);
                    }
                }));
            }
            "playlists.share_library" | "playlists.import_library" => {
                let open = Rc::clone(if key == "playlists.share_library" {
                    &hooks.share_library
                } else {
                    &hooks.import_library
                });
                (hooks.request_parental_settings_if)(
                    Box::new(move || store.is_session_current(epoch)),
                    Box::new(move || {
                        if store.is_session_current(epoch) {
                            open();
                        }
                    }),
                );
            }
            "general.backup" => {
                let backup = Rc::clone(&hooks.backup_command);
                (hooks.request_parental_settings_if)(
                    Box::new(move || store.is_session_current(epoch)),
                    Box::new(move || {
                        if store.is_session_current(epoch) {
                            backup(BackupCommand::Export);
                        }
                    }),
                );
            }
            "general.restore" => (hooks.backup_command)(BackupCommand::RequestRestore),
            "general.send_logs" => {
                port.run_diagnostics((hooks.backup_create_picker)(), (hooks.pacing_so_far)());
            }
            "epg.manage_sources" | "epg.add_source" => {
                (hooks.playlist_action)(SettingsPlaylistAction::GuideSources(port.shown_source()));
            }
            "remote.customize" => (hooks.open_remote_editor)(),
            "playlists.manage" => (hooks.playlist_action)(SettingsPlaylistAction::Manage),
            "playlists.show_all" => {
                self.close();
                port.switch_all_playlists();
            }
            "playlists.add" => {
                // Guard in-session before wiring::navigation::add_playlist's content-only PIN gate
                // so close/reopen retires the prompt; a verified settings PIN sets
                // parental_settings_allowed, so the user is not prompted twice.
                if port.parental_settings_guard(SettingsGuard::ConfiguredPin) {
                    let playlist_action = Rc::clone(&hooks.playlist_action);
                    (hooks.request_parental_settings_if)(
                        Box::new(move || store.is_session_current(epoch)),
                        Box::new(move || {
                            if store.is_session_current(epoch) {
                                playlist_action(SettingsPlaylistAction::Add);
                            }
                        }),
                    );
                } else {
                    (hooks.playlist_action)(SettingsPlaylistAction::Add);
                }
            }
            "playlists.update_all" => port.refresh_all_playlists(),
            "playlists.reorder" => (hooks.playlist_action)(SettingsPlaylistAction::Reorder),
            other => log::info!("iptv settings: {other} is not implemented yet"),
        }
    }
}

#[cfg(test)]
mod tests {
    use iptv_settings::catalog;
    use nsh_core::element::create_root;
    use std::cell::{Cell, RefCell};

    use super::*;
    use crate::stores::fakes::{guide_assign::FakePort, settings as fake_settings};

    #[test]
    fn vpn_needs_a_profile_and_stays_enabled_while_blocked() {
        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
        let (owner, ()) = create_root(|| {
            let values = signal(Arc::new(Settings::new()));
            let original = values.get_untracked();
            let port = fake_settings::FakeSettingsPort::new(values);
            let host = Rc::new(FakePort::default());
            let store = SettingsStore::new(
                port,
                Rc::clone(&host),
                Rc::clone(&host),
                host,
                fake_settings::hooks(),
            );
            store.open();
            let id = RowId::Key("general.vpn");
            // When Unavailable, the entire VPN page is hidden.
            assert!(!store.shown_pages().contains(&"vpn"));

            // When MissingProfile, VPN page appears with setup rows and no disabled switch.
            port.vpn.set(VpnState::MissingProfile);
            store.refresh_screen();
            assert!(store.shown_pages().contains(&"vpn"));
            let vpn_idx = store
                .pages_view()
                .0
                .iter()
                .position(|p| p.key == "vpn")
                .unwrap();
            store.tap_page(vpn_idx);
            assert!(!store.rows_view().iter().any(|row| row.id == Some(id)));
            assert!(
                store
                    .rows_view()
                    .iter()
                    .any(|row| row.id == Some(RowId::Key("vpn.enter_link")))
            );

            let check = |on: bool, value: &str| {
                let row = store
                    .rows_view()
                    .into_iter()
                    .find(|row| row.id == Some(id))
                    .unwrap();
                assert!(matches!(row.kind, SettingsRowKind::Switch { on: actual } if actual == on));
                assert_eq!(row.value, value);
            };
            port.vpn.set(VpnState::Off);
            store.on_external_changed();
            check(false, tr("Off"));
            store.tap_row(id);
            check(true, tr("Connecting…"));
            port.vpn.set(VpnState::Connected);
            store.on_external_changed();
            check(true, tr("✓ Connected"));
            port.vpn.set(VpnState::Blocked);
            store.on_external_changed();
            check(true, tr("✕ Blocked"));
            store.tap_row(id);
            check(false, tr("Off"));
            assert!(Arc::ptr_eq(&original, &values.get_untracked()));
        });
        owner.dispose();
    }

    #[test]
    fn clearing_watch_history_refreshes_on_success_and_reports_failure() {
        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
        let (owner, ()) = create_root(|| {
            for saved in [true, false] {
                let mut port =
                    fake_settings::FakeSettingsPort::new(signal(Arc::new(Settings::new())));
                port.history_clear_saved = saved;
                let host = Rc::new(FakePort::default());
                let resets = signal(0);
                let mut hooks = fake_settings::hooks();
                hooks.reset_watch_history = Rc::new(move || resets.update(|count| *count += 1));
                let store = SettingsStore::new(
                    port,
                    Rc::clone(&host),
                    Rc::clone(&host),
                    Rc::clone(&host),
                    hooks,
                );

                store.open();
                store.tap_row(RowId::Key("history.clear"));
                assert!(store.confirm_editor().is_some());
                assert_eq!(resets.get_untracked(), 0);
                store.editor_action(EditorAction::Commit);
                assert!(store.confirm_editor().is_none());
                assert_eq!(resets.get_untracked(), 1);

                host.poll_tasks();
                assert_eq!(
                    port.watch_order_refreshes.get_untracked(),
                    usize::from(saved)
                );
                if saved {
                    assert!(host.notices.borrow().is_empty());
                } else {
                    assert_eq!(
                        host.notices.borrow().as_slice(),
                        [StoreNotice::RecentChannelChangesSaveFailed]
                    );
                }
            }
        });
        owner.dispose();
    }

    fn row(page: &str, key: &str, settings: &Settings) -> Row {
        let page = PAGES.iter().find(|p| p.key == page).unwrap();
        settings_screen::rows(
            page,
            &Ctx {
                settings,
                offer: &crate::wiring::settings_offer::offer_now,
            },
        )
        .into_iter()
        .find(|r| r.key() == Some(key))
        .unwrap()
    }

    #[test]
    fn every_setting_has_a_page_or_is_not_offered() {
        let placed = |section: Section| {
            PAGES
                .iter()
                .any(|p| p.parts.contains(&Part::Section(section)))
        };
        for section in Section::ALL {
            if section != Section::Playlists && !catalog::section(section).is_empty() {
                assert!(placed(section), "{section:?} has no page");
            }
        }
        let privacy = row("about", "about.privacy_policy", &Settings::new());
        let status = Ctx {
            settings: &Settings::new(),
            offer: &crate::wiring::settings_offer::offer_now,
        }
        .status(&privacy);
        assert_eq!(status, Status::Active);
        for key in ["playlists.manage", "general.about"] {
            assert!(catalog::command(key).is_some(), "{key}");
        }
        for p in PAGES {
            assert!(!words::page(p.key).is_empty(), "{}", p.key);
        }
        let page = PAGES.iter().find(|p| p.key == "playlists").unwrap();
        let shown: Vec<_> = settings_screen::rows(
            page,
            &Ctx {
                settings: &Settings::new(),
                offer: &crate::wiring::settings_offer::offer_now,
            },
        )
        .into_iter()
        .filter_map(|r| r.key().map(str::to_owned))
        .collect();
        for setting in catalog::section(Section::Playlists) {
            let offered = crate::wiring::settings_offer::offer_now(setting.key);
            if offered != Offer::Hidden && setting.scope == iptv_settings::Scope::Global {
                assert!(
                    shown.iter().any(|k| k == setting.key),
                    "{} has no row",
                    setting.key
                );
            }
        }
    }

    #[test]
    fn no_wired_setting_is_switched_off_by_another() {
        use iptv_settings::schema::Effect as DependencyEffect;
        for key in crate::wiring::settings_offer::WIRED {
            let s = catalog::setting(key).unwrap();
            assert!(
                s.depends
                    .iter()
                    .all(|d| d.effect != DependencyEffect::Enabled),
                "{key}"
            );
        }
    }

    #[test]
    fn remote_keys_map_to_the_screen() {
        assert_eq!(screen_key(Action::MoveLeft), Some(Key::Left));
        assert_eq!(screen_key(Action::Select), Some(Key::Ok));
        assert_eq!(screen_key(Action::ChannelDown), Some(Key::PageDown));
        assert_eq!(screen_key(Action::Digit(3)), None);
        assert_eq!(screen_key(Action::ShowMenu), Some(Key::Menu));
    }

    #[test]
    fn a_confirmation_says_what_goes() {
        assert!(confirm_question_for("epg.clear", false).contains("stored programs are deleted"));
        assert_eq!(
            confirm_question_for("general.reset_watch_time", false),
            "This cannot be undone."
        );
    }

    #[derive(Default)]
    struct DeferredState {
        settings: RefCell<Settings>,
        parental_has_pin: Cell<bool>,
        parental_allowed: Cell<bool>,
        vpn_state: Cell<VpnState>,
        playlists: RefCell<Vec<Playlist>>,
        shown_sources: RefCell<Vec<SourceId>>,
        saved_settings: RefCell<Vec<(String, Value)>>,
        vpn_toggles: RefCell<Vec<bool>>,
        handoff: RefCell<Option<crate::host::vpn_handoff::HandoffSession>>,
        raw_imports: Cell<usize>,
        text_imports: RefCell<Vec<String>>,
        text_replies: RefCell<Vec<futures_channel::oneshot::Sender<ImportResult>>>,
        toggled_playlists: RefCell<Vec<SourceId>>,
        cleared_history: Cell<usize>,
        cleared_guide: Cell<usize>,
        updated_guide: Cell<usize>,
        raw_notices: RefCell<Vec<String>>,
    }

    struct DeferredPort(Rc<DeferredState>);

    impl SettingsPort for DeferredPort {
        fn vpn_state(&self) -> VpnState {
            self.0.vpn_state.get()
        }
        fn vpn_command(&self, cmd: VpnCommand) -> BoxFuture<VpnReply> {
            match cmd {
                VpnCommand::SetEnabled(enable) => {
                    self.0.vpn_toggles.borrow_mut().push(enable);
                    let next = if enable {
                        VpnState::Connected
                    } else {
                        VpnState::Off
                    };
                    self.0.vpn_state.set(next);
                    Box::pin(async move { VpnReply::State(next) })
                }
                VpnCommand::InspectSummary => {
                    Box::pin(async { VpnReply::Summary(VpnSummary::default()) })
                }
                VpnCommand::StartPhoneHandoff => {
                    let session = self.0.handoff.borrow_mut().take();
                    Box::pin(async move { VpnReply::Handoff(session) })
                }
                VpnCommand::ImportRaw(_) => {
                    self.0.raw_imports.set(self.0.raw_imports.get() + 1);
                    Box::pin(async {
                        VpnReply::Import(ImportResult::Failed("Not a VPN link.".to_owned()))
                    })
                }
                VpnCommand::ImportText(text) => {
                    self.0.text_imports.borrow_mut().push(text);
                    let (tx, rx) = futures_channel::oneshot::channel();
                    self.0.text_replies.borrow_mut().push(tx);
                    Box::pin(
                        async move { VpnReply::Import(rx.await.unwrap_or(ImportResult::Canceled)) },
                    )
                }
                _ => Box::pin(async { VpnReply::Done }),
            }
        }
        fn mapping_catalog(&self) -> BoxFuture<Option<Vec<Entry>>> {
            Box::pin(async { None })
        }
        fn set_mapping(
            &self,
            _subject: Subject,
            _target: MappingTarget,
            _priority: Option<Priority>,
        ) -> BoxFuture<bool> {
            Box::pin(async { true })
        }
        fn settings(&self) -> Arc<Settings> {
            Arc::new(self.0.settings.borrow().clone())
        }
        fn set_setting(&self, key: &str, value: Value) -> Result<(), SaveError> {
            self.0
                .saved_settings
                .borrow_mut()
                .push((key.to_owned(), value));
            Ok(())
        }
        fn platform_offer(&self, _key: &str) -> Offer {
            Offer::Active
        }
        fn playlists(&self) -> Vec<Playlist> {
            self.0.playlists.borrow().clone()
        }
        fn toggle_playlist_enabled(&self, id: SourceId) -> BoxFuture<Result<(), bool>> {
            self.0.toggled_playlists.borrow_mut().push(id);
            Box::pin(async { Ok(()) })
        }
        fn parental_settings_guard(&self, guard: SettingsGuard<'_>) -> bool {
            guard.requires_pin(
                iptv_runtime::parental::SettingsPinScope::from_settings(&self.0.settings.borrow()),
                self.0.parental_has_pin.get(),
                self.0.parental_allowed.get(),
            )
        }
        fn parental_content_closed(&self) {}
        fn restore_is_pending(&self) -> bool {
            false
        }
        fn guide_status(&self) -> GuideStatus {
            GuideStatus::from_snapshot(None)
        }
        fn shown_source(&self) -> Option<SourceId> {
            self.0.shown_sources.borrow().first().copied()
        }
        fn shown_sources(&self) -> Vec<SourceId> {
            self.0.shown_sources.borrow().clone()
        }
        fn shown_sources_summary(&self) -> Option<(usize, usize, usize)> {
            None
        }
        fn clear_watch_history(&self) -> BoxFuture<bool> {
            self.0.cleared_history.set(self.0.cleared_history.get() + 1);
            Box::pin(async { true })
        }
        fn refresh_watch_order(&self) {}
        fn update_guide_now(&self, on_done: Box<dyn FnOnce()>) -> bool {
            if self.0.shown_sources.borrow().is_empty() {
                return false;
            }
            self.0.updated_guide.set(self.0.updated_guide.get() + 1);
            on_done();
            true
        }
        fn clear_guide_data(&self, on_done: Box<dyn FnOnce(bool)>) -> bool {
            if self.0.shown_sources.borrow().is_empty() {
                return false;
            }
            self.0.cleared_guide.set(self.0.cleared_guide.get() + 1);
            on_done(true);
            true
        }
        fn switch_all_playlists(&self) {}
        fn refresh_all_playlists(&self) {}
        fn open_url(&self, _url: &'static str) -> BoxFuture<bool> {
            Box::pin(async { true })
        }
        fn run_diagnostics(&self, _create_picker: bool, _pacing: Vec<String>) {}
        fn system_never_matches_frame_rate(&self) -> bool {
            false
        }
        fn is_linux(&self) -> bool {
            true
        }
        fn text_factor(&self) -> f32 {
            1.0
        }
        fn notify_raw(&self, message: &str) {
            self.0.raw_notices.borrow_mut().push(message.to_owned());
        }
    }

    struct ReadyTasks;
    impl TaskPort for ReadyTasks {
        fn spawn(&self, mut fut: BoxFuture<()>) {
            let waker = std::task::Waker::noop();
            let mut cx = std::task::Context::from_waker(waker);
            let _ = fut.as_mut().poll(&mut cx);
        }
    }

    struct NoNotices;
    impl NoticePort for NoNotices {
        fn notify(&self, _notice: StoreNotice) {}
    }

    struct RecordingNotices(Rc<RefCell<Vec<StoreNotice>>>);
    impl NoticePort for RecordingNotices {
        fn notify(&self, notice: StoreNotice) {
            self.0.borrow_mut().push(notice);
        }
    }

    struct NoKeyboard;
    impl KeyboardPort for NoKeyboard {
        fn dismiss_keyboard(&self) {}
    }

    fn synthetic_playlist(id: i64, incarnation: &str) -> Playlist {
        Playlist {
            incarnation: incarnation.into(),
            policy: Default::default(),
            id: SourceId(id),
            name: format!("Synthetic {id}"),
            kind: iptv_providers::model::SourceKind::M3u,
            channels: 1,
            has_movies: false,
            has_series: false,
            movies_failed: None,
            series_failed: None,
            updated_at: None,
            failed: None,
            guides: Vec::new(),
            guide_failed: false,
            user_agent: None,
            from_file: false,
            linked: false,
        }
    }

    fn protected_settings_state() -> Rc<DeferredState> {
        let mut settings = Settings::new();
        settings
            .set(
                keys::PARENTAL_REQUIRE_PIN_FOR.as_str(),
                Value::choice("blocked_content_and_settings"),
            )
            .unwrap();
        Rc::new(DeferredState {
            settings: RefCell::new(settings),
            parental_has_pin: Cell::new(true),
            parental_allowed: Cell::new(true),
            vpn_state: Cell::new(VpnState::Off),
            playlists: RefCell::new(vec![synthetic_playlist(1, "inc-1")]),
            shown_sources: RefCell::new(vec![SourceId(1)]),
            ..Default::default()
        })
    }

    type ParkedCheck = Rc<RefCell<Option<Box<dyn Fn() -> bool>>>>;
    type ParkedGuard = Rc<RefCell<Option<(Box<dyn Fn() -> bool>, Box<dyn FnOnce()>)>>>;

    #[test]
    fn stale_settings_write_after_close_does_not_save() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let state = protected_settings_state();
        let parked: ParkedGuard = Rc::default();
        let parked_hook = Rc::clone(&parked);
        let mut hooks = crate::stores::fakes::settings::hooks();
        hooks.protected_settings_if = Rc::new(move |current, done| {
            *parked_hook.borrow_mut() = Some((current, done));
        });
        let (owner, ()) = nsh_core::element::create_root(|| {
            let store = SettingsStore::new(
                DeferredPort(Rc::clone(&state)),
                ReadyTasks,
                NoNotices,
                NoKeyboard,
                hooks,
            );
            store.open();
            state.parental_allowed.set(false);
            store.apply_effect(Effect::Set {
                key: "guide.autoplay",
                value: Value::Bool(false),
            });
            assert!(parked.borrow().is_some());

            store.close();
            state.parental_allowed.set(true);
            let (current, done) = parked.borrow_mut().take().unwrap();
            assert!(
                !current(),
                "closed Settings session must not remain current"
            );
            done();

            assert!(
                state.saved_settings.borrow().is_empty(),
                "closing Settings before PIN approval must not apply stale write"
            );
        });
        owner.dispose();
    }

    #[test]
    fn stale_settings_command_after_close_and_reopen_does_not_run() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let state = protected_settings_state();
        let parked: ParkedGuard = Rc::default();
        let parked_hook = Rc::clone(&parked);
        let mut hooks = crate::stores::fakes::settings::hooks();
        hooks.protected_settings_if = Rc::new(move |current, done| {
            *parked_hook.borrow_mut() = Some((current, done));
        });
        let (owner, ()) = nsh_core::element::create_root(|| {
            let store = SettingsStore::new(
                DeferredPort(Rc::clone(&state)),
                ReadyTasks,
                NoNotices,
                NoKeyboard,
                hooks,
            );
            store.open();
            state.parental_allowed.set(false);
            store.run("history.clear");
            assert!(parked.borrow().is_some());

            store.close();
            state.parental_allowed.set(true);
            store.open();
            let (current, done) = parked.borrow_mut().take().unwrap();
            assert!(
                !current(),
                "reopened Settings session must retire old guard"
            );
            done();

            assert_eq!(
                state.cleared_history.get(),
                0,
                "reopening Settings before PIN approval must not run stale command"
            );
        });
        owner.dispose();
    }

    #[test]
    fn vpn_toggle_after_pin_preserves_intended_state_rather_than_inverting_live_state() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let state = protected_settings_state();
        let parked: ParkedGuard = Rc::default();
        let parked_hook = Rc::clone(&parked);
        let mut hooks = crate::stores::fakes::settings::hooks();
        hooks.protected_settings_if = Rc::new(move |current, done| {
            *parked_hook.borrow_mut() = Some((current, done));
        });
        let (owner, ()) = nsh_core::element::create_root(|| {
            let store = SettingsStore::new(
                DeferredPort(Rc::clone(&state)),
                ReadyTasks,
                NoNotices,
                NoKeyboard,
                hooks,
            );
            store.open();
            state.vpn_state.set(VpnState::Off);
            state.parental_allowed.set(false);
            store.run("general.vpn"); // User requested enabling VPN (Off -> On)
            assert!(parked.borrow().is_some());

            // VPN connects externally before PIN approval completes.
            state.vpn_state.set(VpnState::Connected);
            state.parental_allowed.set(true);
            let (current, done) = parked.borrow_mut().take().unwrap();
            assert!(current(), "open Settings session must remain current");
            done();

            assert_eq!(
                *state.vpn_toggles.borrow(),
                vec![true],
                "PIN-deferred VPN enable must not invert to disable when VPN connected in flight"
            );
        });
        owner.dispose();
    }

    /// Runs spawned tasks and re-polls the pending ones on demand, so tests
    /// can feed channels between polls.
    #[derive(Clone, Default)]
    struct QueuedTasks(Rc<RefCell<Vec<BoxFuture<()>>>>);
    impl QueuedTasks {
        fn run(&self) {
            let waker = std::task::Waker::noop();
            let mut cx = std::task::Context::from_waker(waker);
            loop {
                let pending = std::mem::take(&mut *self.0.borrow_mut());
                if pending.is_empty() {
                    return;
                }
                let mut still = Vec::new();
                for mut fut in pending {
                    if fut.as_mut().poll(&mut cx).is_pending() {
                        still.push(fut);
                    }
                }
                let spawned = !self.0.borrow().is_empty();
                self.0.borrow_mut().extend(still);
                if !spawned {
                    return;
                }
            }
        }
    }
    impl TaskPort for QueuedTasks {
        fn spawn(&self, fut: BoxFuture<()>) {
            self.0.borrow_mut().push(fut);
        }
    }

    fn unprotected_vpn_store(state: &Rc<DeferredState>, tasks: &QueuedTasks) -> SettingsStore {
        state.parental_has_pin.set(false);
        let store = SettingsStore::new(
            DeferredPort(Rc::clone(state)),
            tasks.clone(),
            NoNotices,
            NoKeyboard,
            crate::stores::fakes::settings::hooks(),
        );
        store.open();
        tasks.run();
        store
    }

    #[test]
    fn phone_handoff_survives_remote_focus_moves() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let state = protected_settings_state();
        let tasks = QueuedTasks::default();
        let (phone_tx, incoming) = futures_channel::mpsc::unbounded();
        let (_expire_tx, expired) = futures_channel::oneshot::channel();
        *state.handoff.borrow_mut() = Some(crate::host::vpn_handoff::HandoffSession::for_test(
            incoming, expired,
        ));
        let (owner, ()) = nsh_core::element::create_root(|| {
            let store = unprotected_vpn_store(&state, &tasks);
            store.run("vpn.setup_phone");
            tasks.run();
            assert!(matches!(
                store.vpn_ui_inner().editor,
                Some(vpn::VpnEditorView::PhoneSetup { .. })
            ));

            // Remote focus moves redraw the QR screen; they must not end it.
            store.vpn_key(Key::Down);
            store.vpn_key(Key::Up);

            for attempt in 1..=2 {
                let (submission, mut reply) =
                    crate::host::vpn_handoff::IncomingSubmission::for_test(b"garbage");
                phone_tx.unbounded_send(submission).unwrap();
                tasks.run();
                assert_eq!(
                    reply.try_recv().unwrap(),
                    Some(Err("Not a VPN link.".to_owned())),
                    "submission {attempt} must reach the importer, not 'Setup was closed.'"
                );
                // A failed submission redraws the error note; retries still work.
            }
            assert_eq!(state.raw_imports.get(), 2);

            // Closing Settings retires the handoff.
            store.close();
            let (submission, mut reply) =
                crate::host::vpn_handoff::IncomingSubmission::for_test(b"late");
            phone_tx.unbounded_send(submission).unwrap();
            tasks.run();
            assert_eq!(
                reply.try_recv().unwrap(),
                Some(Err("Setup was closed.".to_owned()))
            );
            assert_eq!(state.raw_imports.get(), 2);
        });
        owner.dispose();
    }

    #[test]
    fn editing_the_link_during_a_check_cancels_it_instead_of_sticking() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let state = protected_settings_state();
        let tasks = QueuedTasks::default();
        let (owner, ()) = nsh_core::element::create_root(|| {
            let store = unprotected_vpn_store(&state, &tasks);
            store.run("vpn.enter_link");
            store.vpn_action_inner(vpn::VpnAction::SetLinkText("vless://old".to_owned()));
            store.vpn_action_inner(vpn::VpnAction::SubmitLink);
            tasks.run();
            let note = |store: &SettingsStore| match store.vpn_ui_inner().editor {
                Some(vpn::VpnEditorView::Link { note, .. }) => note,
                other => panic!("expected the link editor, got {other:?}"),
            };
            assert_eq!(note(&store), "Checking link…");

            store.vpn_action_inner(vpn::VpnAction::SetLinkText("vless://new".to_owned()));
            assert_eq!(note(&store), "", "editing must end the check");

            // The old link's result arrives late and must not land on the new text.
            let old = state.text_replies.borrow_mut().remove(0);
            let _ = old.send(ImportResult::Failed("old link failed".to_owned()));
            tasks.run();
            assert_eq!(note(&store), "");

            store.vpn_action_inner(vpn::VpnAction::SubmitLink);
            tasks.run();
            assert_eq!(
                *state.text_imports.borrow(),
                vec!["vless://old".to_owned(), "vless://new".to_owned()],
                "Done must submit the edited link"
            );
            let new = state.text_replies.borrow_mut().remove(0);
            let _ = new.send(ImportResult::Failed("new link failed".to_owned()));
            tasks.run();
            assert_eq!(note(&store), "new link failed");
        });
        owner.dispose();
    }

    #[test]
    fn blocked_banner_remote_navigation_reaches_all_four_actions() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let state = protected_settings_state();
        state.vpn_state.set(VpnState::Blocked);
        let (owner, ()) = nsh_core::element::create_root(|| {
            let store = SettingsStore::new(
                DeferredPort(Rc::clone(&state)),
                ReadyTasks,
                NoNotices,
                NoKeyboard,
                crate::stores::fakes::settings::hooks(),
            );
            assert!(!store.is_open());
            assert_eq!(store.vpn_overlay().1, Some(0));
            assert!(!store.key(Action::Back), "Back must pass through to player");
            assert!(store.key(Action::MoveRight));
            assert_eq!(store.vpn_overlay().1, Some(1));
            assert!(store.key(Action::MoveRight));
            assert_eq!(store.vpn_overlay().1, Some(2));
            assert!(store.key(Action::MoveRight));
            assert_eq!(store.vpn_overlay().1, Some(3));
            assert!(store.key(Action::MoveRight));
            assert_eq!(store.vpn_overlay().1, Some(3), "clamped at last button");
            assert!(store.key(Action::MoveLeft));
            assert_eq!(store.vpn_overlay().1, Some(2));
            // Select "Turn off VPN" (index 2).
            assert!(store.key(Action::Select));
            assert_eq!(*state.vpn_toggles.borrow(), vec![false]);
            assert_eq!(store.vpn_overlay().1, None);
            assert!(
                !store.key(Action::MoveRight),
                "inactive once no longer blocked"
            );
        });
        owner.dispose();
    }

    #[test]
    fn stale_epg_clear_after_close_does_not_delete_guide_data() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let state = protected_settings_state();
        let parked: ParkedGuard = Rc::default();
        let parked_hook = Rc::clone(&parked);
        let mut hooks = crate::stores::fakes::settings::hooks();
        hooks.protected_settings_if = Rc::new(move |current, done| {
            *parked_hook.borrow_mut() = Some((current, done));
        });
        let (owner, ()) = nsh_core::element::create_root(|| {
            let store = SettingsStore::new(
                DeferredPort(Rc::clone(&state)),
                ReadyTasks,
                NoNotices,
                NoKeyboard,
                hooks,
            );
            store.open();
            state.parental_allowed.set(false);
            store.run("epg.clear");
            assert!(parked.borrow().is_some());

            store.close();
            state.parental_allowed.set(true);
            let (current, done) = parked.borrow_mut().take().unwrap();
            assert!(
                !current(),
                "closed Settings session must retire epg.clear guard"
            );
            done();

            assert_eq!(
                state.cleared_guide.get(),
                0,
                "closing Settings before PIN approval must not delete guide data"
            );
        });
        owner.dispose();
    }

    #[test]
    fn stale_change_pin_after_close_and_reopen_retires_guard() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let state = protected_settings_state();
        let still_open_guard: ParkedCheck = Rc::default();
        let guard_hook = Rc::clone(&still_open_guard);
        let mut hooks = crate::stores::fakes::settings::hooks();
        hooks.change_pin = Rc::new(move |still_open| {
            *guard_hook.borrow_mut() = Some(still_open);
        });
        let (owner, ()) = nsh_core::element::create_root(|| {
            let store = SettingsStore::new(
                DeferredPort(Rc::clone(&state)),
                ReadyTasks,
                NoNotices,
                NoKeyboard,
                hooks,
            );
            store.open();
            store.run("parental.change_pin");
            let guard = still_open_guard.borrow_mut().take().unwrap();
            assert!(guard(), "change_pin guard must be active in same session");

            store.close();
            assert!(!guard(), "closed Settings session must retire change_pin");

            store.open();
            assert!(
                !guard(),
                "reopening Settings must not revive a stale change_pin guard"
            );
        });
        owner.dispose();
    }

    #[test]
    fn stale_backup_export_after_close_and_reopen_does_not_run() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let state = protected_settings_state();
        let parked: ParkedGuard = Rc::default();
        let parked_hook = Rc::clone(&parked);
        let exports = Rc::new(Cell::new(0usize));
        let exports_hook = Rc::clone(&exports);
        let mut hooks = crate::stores::fakes::settings::hooks();
        hooks.request_parental_settings_if = Rc::new(move |current, done| {
            *parked_hook.borrow_mut() = Some((current, done));
        });
        hooks.backup_command = Rc::new(move |cmd| {
            if matches!(cmd, BackupCommand::Export) {
                exports_hook.set(exports_hook.get() + 1);
            }
        });
        let (owner, ()) = nsh_core::element::create_root(|| {
            let store = SettingsStore::new(
                DeferredPort(Rc::clone(&state)),
                ReadyTasks,
                NoNotices,
                NoKeyboard,
                hooks,
            );
            store.open();
            store.run("general.backup");
            assert!(parked.borrow().is_some());

            store.close();
            store.open();
            let (current, done) = parked.borrow_mut().take().unwrap();
            assert!(
                !current(),
                "reopened Settings session must retire backup export guard"
            );
            done();

            assert_eq!(
                exports.get(),
                0,
                "closing and reopening Settings before secondary PIN check must not export"
            );
        });
        owner.dispose();
    }

    #[test]
    fn stale_share_and_import_library_after_close_and_reopen_do_not_run() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let state = protected_settings_state();
        let parked: ParkedGuard = Rc::default();
        let parked_hook = Rc::clone(&parked);
        let shares = Rc::new(Cell::new(0usize));
        let shares_hook = Rc::clone(&shares);
        let imports = Rc::new(Cell::new(0usize));
        let imports_hook = Rc::clone(&imports);
        let mut hooks = crate::stores::fakes::settings::hooks();
        hooks.request_parental_settings_if = Rc::new(move |current, done| {
            *parked_hook.borrow_mut() = Some((current, done));
        });
        hooks.share_library = Rc::new(move || shares_hook.set(shares_hook.get() + 1));
        hooks.import_library = Rc::new(move || imports_hook.set(imports_hook.get() + 1));
        let (owner, ()) = nsh_core::element::create_root(|| {
            let store = SettingsStore::new(
                DeferredPort(Rc::clone(&state)),
                ReadyTasks,
                NoNotices,
                NoKeyboard,
                hooks,
            );
            store.open();
            store.run("playlists.share_library");
            assert!(parked.borrow().is_some());

            store.close();
            store.open();
            let (current, done) = parked.borrow_mut().take().unwrap();
            assert!(
                !current(),
                "reopened Settings session must retire share_library guard"
            );
            done();
            assert_eq!(shares.get(), 0);

            store.run("playlists.import_library");
            assert!(parked.borrow().is_some());

            store.close();
            let (current, done) = parked.borrow_mut().take().unwrap();
            assert!(
                !current(),
                "closed Settings session must retire import_library guard"
            );
            done();
            assert_eq!(imports.get(), 0);
        });
        owner.dispose();
    }

    #[test]
    fn stale_playlist_actions_after_close_and_reopen_do_not_run() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let state = protected_settings_state();
        state.playlists.borrow_mut().push(Playlist {
            incarnation: "generated".into(),
            policy: Default::default(),
            id: SourceId(1),
            name: "Synthetic".into(),
            kind: iptv_providers::model::SourceKind::M3u,
            channels: 1,
            has_movies: false,
            has_series: false,
            movies_failed: None,
            series_failed: None,
            updated_at: None,
            failed: None,
            guides: Vec::new(),
            guide_failed: false,
            user_agent: None,
            from_file: false,
            linked: false,
        });
        let parked: ParkedGuard = Rc::default();
        let parked_hook = Rc::clone(&parked);
        let actions = Rc::new(RefCell::new(Vec::new()));
        let actions_hook = Rc::clone(&actions);
        let mut hooks = crate::stores::fakes::settings::hooks();
        hooks.protected_settings_if = Rc::new(move |current, done| {
            *parked_hook.borrow_mut() = Some((current, done));
        });
        hooks.playlist_action = Rc::new(move |action| {
            actions_hook.borrow_mut().push(action);
        });
        let (owner, ()) = nsh_core::element::create_root(|| {
            let store = SettingsStore::new(
                DeferredPort(Rc::clone(&state)),
                ReadyTasks,
                NoNotices,
                NoKeyboard,
                hooks,
            );
            store.open();
            state.parental_allowed.set(false);
            store.apply_effect(Effect::ConfirmPlaylistDeletion(1));
            assert!(parked.borrow().is_some());

            store.close();
            state.parental_allowed.set(true);
            store.open();
            let (current, done) = parked.borrow_mut().take().unwrap();
            assert!(
                !current(),
                "reopened Settings session must retire ConfirmPlaylistDeletion guard"
            );
            done();
            assert!(actions.borrow().is_empty());

            state.parental_allowed.set(false);
            store.apply_effect(Effect::TogglePlaylist(1));
            assert!(parked.borrow().is_some());

            store.close();
            state.parental_allowed.set(true);
            let (current, done) = parked.borrow_mut().take().unwrap();
            assert!(
                !current(),
                "closed Settings session must retire TogglePlaylist guard"
            );
            done();
            assert!(state.toggled_playlists.borrow().is_empty());
        });
        owner.dispose();
    }

    #[test]
    fn epg_clear_and_update_reject_changed_or_replaced_shown_source_after_pin() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let state = protected_settings_state();
        *state.playlists.borrow_mut() = vec![
            synthetic_playlist(1, "inc-a"),
            synthetic_playlist(2, "inc-b"),
        ];
        *state.shown_sources.borrow_mut() = vec![SourceId(1)];
        let parked: ParkedGuard = Rc::default();
        let parked_hook = Rc::clone(&parked);
        let mut hooks = crate::stores::fakes::settings::hooks();
        hooks.protected_settings_if = Rc::new(move |current, done| {
            *parked_hook.borrow_mut() = Some((current, done));
        });
        let (owner, ()) = nsh_core::element::create_root(|| {
            let store = SettingsStore::new(
                DeferredPort(Rc::clone(&state)),
                ReadyTasks,
                NoNotices,
                NoKeyboard,
                hooks,
            );
            store.open();
            state.parental_allowed.set(false);
            store.run("epg.clear");
            assert!(parked.borrow().is_some());

            // Shown source switches from A (1) to B (2) while PIN is pending.
            *state.shown_sources.borrow_mut() = vec![SourceId(2)];
            state.parental_allowed.set(true);
            let (current, done) = parked.borrow_mut().take().unwrap();
            assert!(
                !current(),
                "epg.clear guard must retire when shown source changes in-session"
            );
            done();
            assert_eq!(
                state.cleared_guide.get(),
                0,
                "epg.clear must not delete guide data for a different shown source"
            );

            // Same SourceId(1) is replaced with a new incarnation while PIN is pending.
            *state.shown_sources.borrow_mut() = vec![SourceId(1)];
            state.parental_allowed.set(false);
            store.run("epg.update_now");
            assert!(parked.borrow().is_some());

            state.playlists.borrow_mut()[0].incarnation = "inc-a-replaced".into();
            state.parental_allowed.set(true);
            let (current, done) = parked.borrow_mut().take().unwrap();
            assert!(
                !current(),
                "epg.update_now guard must retire when shown source incarnation changes"
            );
            done();
            assert_eq!(
                state.updated_guide.get(),
                0,
                "epg.update_now must not run for a replaced playlist incarnation"
            );
        });
        owner.dispose();
    }

    #[test]
    fn stale_add_playlist_under_content_only_pin_after_close_and_reopen_does_not_open_wizard() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let mut settings = Settings::new();
        settings
            .set(
                keys::PARENTAL_REQUIRE_PIN_FOR.as_str(),
                Value::choice("blocked_content"),
            )
            .unwrap();
        let state = Rc::new(DeferredState {
            settings: RefCell::new(settings),
            parental_has_pin: Cell::new(true),
            parental_allowed: Cell::new(false),
            vpn_state: Cell::new(VpnState::Off),
            playlists: RefCell::new(vec![synthetic_playlist(1, "inc-1")]),
            shown_sources: RefCell::new(vec![SourceId(1)]),
            ..Default::default()
        });
        let parked: ParkedGuard = Rc::default();
        let parked_hook = Rc::clone(&parked);
        let actions = Rc::new(RefCell::new(Vec::new()));
        let actions_hook = Rc::clone(&actions);
        let mut hooks = crate::stores::fakes::settings::hooks();
        hooks.request_parental_settings_if = Rc::new(move |current, done| {
            *parked_hook.borrow_mut() = Some((current, done));
        });
        hooks.playlist_action = Rc::new(move |action| {
            actions_hook.borrow_mut().push(action);
        });
        let (owner, ()) = nsh_core::element::create_root(|| {
            let store = SettingsStore::new(
                DeferredPort(Rc::clone(&state)),
                ReadyTasks,
                NoNotices,
                NoKeyboard,
                hooks,
            );
            store.open();
            store.run("playlists.add");
            assert!(
                parked.borrow().is_some(),
                "playlists.add under content-only PIN must park behind request_parental_settings_if"
            );
            assert!(actions.borrow().is_empty());

            store.close();
            store.open();
            let (current, done) = parked.borrow_mut().take().unwrap();
            assert!(
                !current(),
                "reopened Settings session must retire playlists.add secondary PIN guard"
            );
            done();
            assert!(
                actions.borrow().is_empty(),
                "stale playlists.add after close/reopen must not open wizard"
            );

            // Direct no-PIN path still opens wizard immediately without parking.
            state.parental_has_pin.set(false);
            store.run("playlists.add");
            assert!(parked.borrow().is_none());
            assert_eq!(*actions.borrow(), vec![SettingsPlaylistAction::Add]);
        });
        owner.dispose();
    }

    #[test]
    fn epg_clear_and_update_with_no_shown_playlist_and_pin_preserve_no_source_notice() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let state = protected_settings_state();
        state.playlists.borrow_mut().clear();
        state.shown_sources.borrow_mut().clear();
        let parked: ParkedGuard = Rc::default();
        let parked_hook = Rc::clone(&parked);
        let notices = Rc::new(RefCell::new(Vec::new()));
        let mut hooks = crate::stores::fakes::settings::hooks();
        hooks.protected_settings_if = Rc::new(move |current, done| {
            *parked_hook.borrow_mut() = Some((current, done));
        });
        let (owner, ()) = nsh_core::element::create_root(|| {
            let store = SettingsStore::new(
                DeferredPort(Rc::clone(&state)),
                ReadyTasks,
                RecordingNotices(Rc::clone(&notices)),
                NoKeyboard,
                hooks,
            );
            store.open();
            state.parental_allowed.set(false);
            store.run("epg.clear");
            assert!(
                parked.borrow().is_some(),
                "epg.clear with no shown playlist and PIN required must still park for PIN"
            );

            state.parental_allowed.set(true);
            let (current, done) = parked.borrow_mut().take().unwrap();
            assert!(
                current(),
                "epg.clear guard must stay current while shown sources remain empty"
            );
            done();
            assert_eq!(*notices.borrow(), vec![StoreNotice::NoPlaylistOnScreen]);
            assert_eq!(state.cleared_guide.get(), 0);

            state.parental_allowed.set(false);
            store.run("epg.update_now");
            assert!(
                parked.borrow().is_some(),
                "epg.update_now with no shown playlist and PIN required must still park for PIN"
            );

            state.parental_allowed.set(true);
            let (current, done) = parked.borrow_mut().take().unwrap();
            assert!(
                current(),
                "epg.update_now guard must stay current while shown sources remain empty"
            );
            done();
            assert_eq!(
                *state.raw_notices.borrow(),
                vec![tr("This playlist has no guide source switched on").to_owned()]
            );
            assert_eq!(state.updated_guide.get(), 0);
        });
        owner.dispose();
    }

    #[test]
    fn epg_clear_and_update_with_no_shown_playlist_reject_newly_appearing_playlist_after_pin() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let state = protected_settings_state();
        state.playlists.borrow_mut().clear();
        state.shown_sources.borrow_mut().clear();
        let parked: ParkedGuard = Rc::default();
        let parked_hook = Rc::clone(&parked);
        let mut hooks = crate::stores::fakes::settings::hooks();
        hooks.protected_settings_if = Rc::new(move |current, done| {
            *parked_hook.borrow_mut() = Some((current, done));
        });
        let (owner, ()) = nsh_core::element::create_root(|| {
            let store = SettingsStore::new(
                DeferredPort(Rc::clone(&state)),
                ReadyTasks,
                NoNotices,
                NoKeyboard,
                hooks,
            );
            store.open();
            state.parental_allowed.set(false);
            store.run("epg.clear");
            assert!(parked.borrow().is_some());

            // A playlist appears while PIN is pending.
            state
                .playlists
                .borrow_mut()
                .push(synthetic_playlist(1, "inc-new"));
            state.shown_sources.borrow_mut().push(SourceId(1));
            state.parental_allowed.set(true);
            let (current, done) = parked.borrow_mut().take().unwrap();
            assert!(
                !current(),
                "epg.clear guard must retire when a playlist newly appears during PIN"
            );
            done();
            assert_eq!(
                state.cleared_guide.get(),
                0,
                "epg.clear started with no playlist must never clear a newly appearing playlist"
            );

            // Reset to empty, start epg.update_now, then let a playlist appear during PIN.
            state.playlists.borrow_mut().clear();
            state.shown_sources.borrow_mut().clear();
            state.parental_allowed.set(false);
            store.run("epg.update_now");
            assert!(parked.borrow().is_some());

            state
                .playlists
                .borrow_mut()
                .push(synthetic_playlist(2, "inc-new-2"));
            state.shown_sources.borrow_mut().push(SourceId(2));
            state.parental_allowed.set(true);
            let (current, done) = parked.borrow_mut().take().unwrap();
            assert!(
                !current(),
                "epg.update_now guard must retire when a playlist newly appears during PIN"
            );
            done();
            assert_eq!(
                state.updated_guide.get(),
                0,
                "epg.update_now started with no playlist must never update a newly appearing playlist"
            );
        });
        owner.dispose();
    }

    #[test]
    fn characterize_settings_open_edits_and_actions_across_scope_pin_and_grant_matrix() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let mut settings = Settings::new();
        settings
            .set(
                keys::PARENTAL_REQUIRE_PIN_FOR.as_str(),
                Value::choice("blocked_content"),
            )
            .unwrap();
        let state = Rc::new(DeferredState {
            settings: RefCell::new(settings),
            parental_has_pin: Cell::new(false),
            parental_allowed: Cell::new(true),
            vpn_state: Cell::new(VpnState::Off),
            playlists: RefCell::new(vec![synthetic_playlist(1, "inc-1")]),
            shown_sources: RefCell::new(vec![SourceId(1)]),
            ..Default::default()
        });
        let parked_protected: ParkedGuard = Rc::default();
        let parked_protected_hook = Rc::clone(&parked_protected);
        let parked_request: ParkedGuard = Rc::default();
        let parked_request_hook = Rc::clone(&parked_request);
        let actions = Rc::new(RefCell::new(Vec::new()));
        let actions_hook = Rc::clone(&actions);
        let mut hooks = crate::stores::fakes::settings::hooks();
        hooks.protected_settings_if = Rc::new(move |current, done| {
            *parked_protected_hook.borrow_mut() = Some((current, done));
        });
        hooks.request_parental_settings_if = Rc::new(move |current, done| {
            *parked_request_hook.borrow_mut() = Some((current, done));
        });
        hooks.playlist_action = Rc::new(move |action| {
            actions_hook.borrow_mut().push(action);
        });

        let (owner, ()) = nsh_core::element::create_root(|| {
            let store = SettingsStore::new(
                DeferredPort(Rc::clone(&state)),
                ReadyTasks,
                NoNotices,
                NoKeyboard,
                hooks,
            );

            // 1. blocked_content + missing PIN: open succeeds, ordinary edit saves,
            //    stricter parental.* edit parks for PIN setup.
            store.open();
            assert!(store.is_open());
            assert!(parked_request.borrow().is_none());
            store.apply_effect(Effect::Set {
                key: "guide.autoplay",
                value: Value::Bool(false),
            });
            assert!(parked_protected.borrow().is_none());
            assert_eq!(state.saved_settings.borrow().len(), 1);

            store.apply_effect(Effect::Set {
                key: "parental.live_enabled",
                value: Value::Bool(false),
            });
            assert!(
                parked_protected.borrow().is_some(),
                "stricter parental.* edit must park even under blocked_content with missing PIN"
            );
            assert_eq!(state.saved_settings.borrow().len(), 1);
            // Delayed callback after close/reopen must not save stale parental edit.
            store.close();
            store.open();
            let (current, done) = parked_protected.borrow_mut().take().unwrap();
            assert!(!current());
            done();
            assert_eq!(state.saved_settings.borrow().len(), 1);

            // 2. blocked_content + configured locked PIN: open succeeds, ordinary edit
            //    saves, vpn.toggle runs directly, playlists.add parks behind request guard.
            state.parental_has_pin.set(true);
            state.parental_allowed.set(false);
            store.close();
            store.open();
            assert!(store.is_open());
            assert!(parked_request.borrow().is_none());
            store.apply_effect(Effect::Set {
                key: "guide.autoplay",
                value: Value::Bool(true),
            });
            assert!(parked_protected.borrow().is_none());
            assert_eq!(state.saved_settings.borrow().len(), 2);
            store.run("general.vpn");
            assert!(parked_protected.borrow().is_none());
            assert_eq!(*state.vpn_toggles.borrow(), vec![true]);

            store.run("playlists.add");
            assert!(
                parked_request.borrow().is_some(),
                "playlists.add must park when PIN is configured and locked under blocked_content"
            );
            assert!(actions.borrow().is_empty());
            parked_request.borrow_mut().take();

            // With an open grant, playlists.add runs immediately.
            state.parental_allowed.set(true);
            store.run("playlists.add");
            assert!(parked_request.borrow().is_none());
            assert_eq!(*actions.borrow(), vec![SettingsPlaylistAction::Add]);

            // 3. blocked_content_and_settings + configured locked PIN: open parks,
            //    ordinary edit parks, vpn.toggle parks and preserves captured intent.
            state
                .settings
                .borrow_mut()
                .set(
                    keys::PARENTAL_REQUIRE_PIN_FOR.as_str(),
                    Value::choice("blocked_content_and_settings"),
                )
                .unwrap();
            state.parental_allowed.set(false);
            store.close();
            store.open();
            assert!(!store.is_open());
            assert!(
                parked_request.borrow().is_some(),
                "SettingsStore::open must park under blocked_content_and_settings when locked"
            );
            state.parental_allowed.set(true);
            let (_, open_done) = parked_request.borrow_mut().take().unwrap();
            open_done();
            assert!(store.is_open());

            // Relock while open: vpn.toggle captures intended enable=true while Off,
            // even if vpn_state changes to Connected before callback executes.
            state.parental_allowed.set(false);
            state.vpn_state.set(VpnState::Off);
            state.vpn_toggles.borrow_mut().clear();
            store.run("general.vpn");
            assert!(parked_protected.borrow().is_some());
            state.vpn_state.set(VpnState::Connected);
            state.parental_allowed.set(true);
            let (current, done) = parked_protected.borrow_mut().take().unwrap();
            assert!(current());
            done();
            assert_eq!(
                *state.vpn_toggles.borrow(),
                vec![true],
                "vpn.toggle must preserve captured enable=true intent across PIN wait"
            );

            // 4. blocked_content_and_settings + missing PIN: open succeeds,
            //    ordinary edit still parks (missing PIN setup semantics).
            state.parental_has_pin.set(false);
            state.parental_allowed.set(true);
            store.close();
            store.open();
            assert!(store.is_open());
            assert!(parked_request.borrow().is_none());
            let before_saves = state.saved_settings.borrow().len();
            store.apply_effect(Effect::Set {
                key: "guide.autoplay",
                value: Value::Bool(false),
            });
            assert!(
                parked_protected.borrow().is_some(),
                "ordinary edit under blocked_content_and_settings with missing PIN must park"
            );
            assert_eq!(state.saved_settings.borrow().len(), before_saves);
        });
        owner.dispose();
    }

    use crate::test_support::row_press::{
        self,
        Gesture::{self, Drag, Hold, Tap},
    };

    #[derive(Clone, PartialEq, Props)]
    struct RowProbeProps {
        case: String,
    }

    #[component]
    fn RowProbe(props: RowProbeProps) -> impl IntoElement {
        use crate::kit::facts::{InputFacts, Kit, ThemeFacts, TouchHook};
        let input = signal(crate::Input::Pointer);
        let kit = Kit::new(
            ThemeFacts::new(signal(crate::theme::Theme::default())),
            InputFacts::new(input),
        );
        let published = signal(false);
        let result = signal("Not sampled".to_owned());

        let state = protected_settings_state();
        state.parental_has_pin.set(false);
        *state.playlists.borrow_mut() = (1..41)
            .map(|id| synthetic_playlist(id, &format!("source-{id}")))
            .collect();
        let option = signal(None);
        let mut hooks = crate::stores::fakes::settings::hooks();
        hooks.playlist_action = Rc::new(move |action| {
            assert!(option.get_untracked().is_none());
            option.set(Some(action));
        });
        let store = SettingsStore::new(
            DeferredPort(state.clone()),
            ReadyTasks,
            NoNotices,
            NoKeyboard,
            hooks,
        );
        store.open();
        let page = store
            .pages_view()
            .0
            .iter()
            .position(|p| p.key == "playlists")
            .unwrap();
        store.tap_page(page);
        let data = state.clone();
        drop(set_timeout(row_press::PUBLISH_AT, move || {
            if props.case == "scroll" {
                input.set(crate::Input::Keys);
                store.key(Action::MoveRight);
                for _ in 0..31 {
                    store.key(Action::MoveDown);
                }
            } else {
                match props.case.as_str() {
                    "swap" => data.playlists.borrow_mut().swap(1, 2),
                    "remove" => {
                        data.playlists.borrow_mut().remove(1);
                    }
                    "replace" | "pending" => {
                        data.playlists.borrow_mut()[1] = synthetic_playlist(2, "replacement")
                    }
                    "metadata" => data.playlists.borrow_mut()[1].name.push_str(" renamed"),
                    "stable" => {}
                    _ => unreachable!(),
                }
                // The runtime can expose a replacement before the settings
                // observer has delivered the new rows to the screen.
                if props.case != "pending" {
                    store.playlists_changed();
                }
            }
            published.set(true);
        }));
        let inspect = move || {
            let toggles = state.toggled_playlists.borrow();
            if let Some(action) = option.get_untracked() {
                assert!(toggles.is_empty());
                match action {
                    SettingsPlaylistAction::Options(SourceId(id)) => format!("Options {id}"),
                    SettingsPlaylistAction::Delete(SourceId(id)) => format!("Delete {id}"),
                    other => panic!("unexpected action {other:?}"),
                }
            } else if let Some(id) = toggles.first() {
                assert_eq!(toggles.len(), 1);
                format!("Toggle {}", id.0)
            } else {
                "Canceled".into()
            }
        };

        view()
            .w(px(1280.))
            .h(px(720.))
            .child(text(move || {
                if published.get() {
                    "Published"
                } else {
                    "Initial"
                }
            }))
            .child(text(move || result.get()))
            .child(text("Sample").on_press(move || result.set(inspect())))
            .child(crate::screens::settings_view::layer(
                store,
                kit,
                TouchHook::new(|| {}),
                || false,
            ))
    }

    fn check_press(case: &'static str, selector: &str, gesture: Gesture, expected: &str) {
        let root =
            nsh_core::element::Root::new::<RowProbe>(move || RowProbeProps { case: case.into() });
        row_press::check(
            nsh_engine::EngineConfig::new(root),
            selector,
            gesture,
            expected,
            (case == "scroll")
                .then_some("id:settings-content >> role:checkbox[/^Synthetic 32( · |$)/]"),
            (case == "swap").then_some((
                "id:settings-content >> role:checkbox[/^Synthetic 3( · |$)/]",
                "Toggle 3",
            )),
        );
    }
    const ROW: &str = "id:settings-content >> role:checkbox[/^Synthetic 2( · |$)/]";
    const MORE: &str = "label:More options for Synthetic 2";
    #[test]
    fn list_reuse_controls() {
        check_press("stable", ROW, Tap, "Toggle 2");
        check_press("stable", ROW, Hold, "Options 2");
        check_press("stable", ROW, Drag, "Canceled");
        check_press("metadata", ROW, Tap, "Toggle 2");
        check_press("stable", MORE, Tap, "Options 2");
    }
    #[test]
    fn list_reuse_swap_tap() {
        check_press("swap", ROW, Tap, "Canceled");
    }
    #[test]
    fn list_reuse_swap_hold() {
        check_press("swap", ROW, Hold, "Canceled");
    }
    #[test]
    fn list_reuse_remove_tap() {
        check_press("remove", ROW, Tap, "Canceled");
    }
    #[test]
    fn list_reuse_remove_hold() {
        check_press("remove", ROW, Hold, "Canceled");
    }
    #[test]
    fn list_reuse_scroll_tap() {
        check_press("scroll", ROW, Tap, "Canceled");
    }
    #[test]
    fn list_reuse_scroll_hold() {
        check_press("scroll", ROW, Hold, "Canceled");
    }
    #[test]
    fn list_reuse_replace_tap() {
        check_press("replace", ROW, Tap, "Canceled");
    }
    #[test]
    fn list_reuse_replace_hold() {
        check_press("replace", ROW, Hold, "Canceled");
    }
    #[test]
    fn list_reuse_more_after_swap() {
        check_press("swap", MORE, Tap, "Canceled");
    }
    #[test]
    fn list_reuse_delete_after_swap() {
        let delete = "label:Delete “Synthetic 2”";
        check_press("stable", delete, Tap, "Delete 2");
        check_press("swap", delete, Tap, "Canceled");
    }
    #[test]
    fn list_reuse_pending_replacement() {
        check_press("pending", ROW, Tap, "Canceled");
    }
}
