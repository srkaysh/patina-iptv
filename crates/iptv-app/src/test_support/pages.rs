//! Mounts real page views with synthetic in-memory data and no application root.

use std::{cell::RefCell, io, rc::Rc, sync::Arc};

use iptv_core::vod::Kind;
use iptv_epg::{FeedId, MatchKind};
use iptv_library::{Choice, Current, GuideChannel, SourceId};
use iptv_presentation::{settings::screen::RowId, vod::SourceVod};
use iptv_runtime::data::assign::Applied;
use iptv_settings::Settings;
use nsh_core::{element::Root, prelude::*};

use crate::{
    Input,
    host::qr_scan::{CameraKind, PhotoScan},
    kit::{
        facts::{InputFacts, Kit, ThemeFacts, TouchHook},
        toast::{self, Placement},
    },
    library_ui::{device_sync as device_sync_view, guide_assign_view},
    screens::{settings_view, vod_view},
    shell::ports::{LiveKeyboardPort, LiveNoticePort},
    stores::{
        device_sync::{
            DeviceSyncPort, DeviceSyncStore, SyncDevice, SyncFailure, SyncPhase, SyncRole,
            SyncScope, SyncStatus,
        },
        fakes::{guide_assign::FakePort, settings, vod},
        guide_assign::{GuideAssignStore, LoadedGuideData},
        ports::{BoxFuture, TaskPort},
        settings_screen::SettingsStore,
        vod::{VodHooks, VodStore},
    },
    theme::Theme,
    wiring::settings::FixtureSettings,
};

#[path = "sports_page.rs"]
mod sports_page;

#[derive(Clone, Copy)]
enum State {
    VodEmpty,
    VodLoaded,
    VodSports,
    VodTrailer,
    VodError,
    GuideMatched,
    GuideNoData,
    GuideFiltered,
    SportsGuide,
    SportsLogos,
    SportsOverlap,
    SportsFootballOverlap,
    SportsSoccerOverlap,
    SportsLargeText,
    SportsScores,
    SportsDetails,
    SportsTeamChannels,
    SportsPreferredChannel,
    SportsBye,
    SettingsGeneral,
    SettingsAdvanced,
    SettingsSports,
    SettingsSportsMappings,
    SettingsFontSize,
    SettingsClearHistory,
    SettingsPlayBar,
    SyncImport,
    SyncShare,
    SyncSetup,
    SyncProfileUnavailable,
    SyncRemoteSaveFailed,
    RecentStrip,
}

/// Every page state by name, in the order [`page_state_names`] lists them.
const STATES: &[(&str, State)] = &[
    ("vod-empty", State::VodEmpty),
    ("vod-loaded", State::VodLoaded),
    ("vod-sports", State::VodSports),
    ("vod-trailer", State::VodTrailer),
    ("vod-error", State::VodError),
    ("guide-assign-matched", State::GuideMatched),
    ("guide-assign-no-data", State::GuideNoData),
    ("guide-assign-filtered", State::GuideFiltered),
    ("sports-guide", State::SportsGuide),
    ("sports-guide-logos", State::SportsLogos),
    ("sports-guide-overlap", State::SportsOverlap),
    (
        "sports-guide-overlap-football",
        State::SportsFootballOverlap,
    ),
    ("sports-guide-overlap-soccer", State::SportsSoccerOverlap),
    ("sports-guide-scores", State::SportsScores),
    ("sports-guide-large-text", State::SportsLargeText),
    ("sports-guide-details", State::SportsDetails),
    ("sports-team-channels", State::SportsTeamChannels),
    ("sports-preferred-channel", State::SportsPreferredChannel),
    ("sports-guide-bye", State::SportsBye),
    ("settings-general", State::SettingsGeneral),
    ("settings-advanced", State::SettingsAdvanced),
    ("settings-sports", State::SettingsSports),
    ("settings-sports-mappings", State::SettingsSportsMappings),
    ("settings-font-size", State::SettingsFontSize),
    ("settings-clear-history", State::SettingsClearHistory),
    ("settings-play-bar", State::SettingsPlayBar),
    ("sync-import", State::SyncImport),
    ("sync-share", State::SyncShare),
    ("sync-setup", State::SyncSetup),
    ("sync-profile-unavailable", State::SyncProfileUnavailable),
    ("sync-remote-save-failed", State::SyncRemoteSaveFailed),
    ("recent-strip", State::RecentStrip),
];

impl State {
    fn named(name: &str) -> Option<Self> {
        STATES
            .iter()
            .find(|(known, _)| *known == name)
            .map(|&(_, state)| state)
    }
}

/// The names [`mount_page_state`] accepts.
pub fn page_state_names() -> impl Iterator<Item = &'static str> {
    STATES.iter().map(|&(name, _)| name)
}

/// Mount a real page with synthetic data and isolated in-memory ports.
///
/// [`page_state_names`] lists the supported states. An unknown state
/// returns an invalid-input error.
pub fn mount_page_state(name: &str) -> io::Result<Root> {
    if State::named(name).is_none() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("unknown page state {name:?}"),
        ));
    }
    let name = name.to_owned();
    Ok(Root::new::<PageFixture>(move || PageFixtureProps {
        name: name.clone(),
    }))
}

#[derive(Clone, Copy)]
struct FixtureTasks(Owner);

impl TaskPort for FixtureTasks {
    fn spawn(&self, task: BoxFuture<()>) {
        self.0.run(|| drop(spawn(task)));
    }
}

#[derive(Clone, PartialEq, Props)]
struct PageFixtureProps {
    name: String,
}

#[component]
fn PageFixture(props: PageFixtureProps) -> impl IntoElement {
    let state = State::named(&props.name).expect("mount_page_state validates the fixture name");
    crate::kit::fonts::register();
    let mut preferences = Settings::new();
    if matches!(state, State::SportsLargeText) {
        preferences
            .set(
                iptv_settings::keys::FONT_SIZE.as_str(),
                iptv_settings::Value::choice("extra_large"),
            )
            .expect("the Sports readability fixture uses a catalog font size");
    }
    let settings = signal(Arc::new(preferences));
    provide_context(FixtureSettings(settings));
    let theme = Theme::default();
    // This mount drives actions directly through the views. Only the TV
    // layout fixtures need the focus treatment of the shell’s key mode.
    let input = if idiom() == nsh_core::platform::Idiom::Tv
        || matches!(
            state,
            State::SportsGuide | State::SportsLogos | State::SportsLargeText | State::SportsScores
        ) {
        Input::Keys
    } else {
        Input::Pointer
    };
    let kit = Kit::new(
        ThemeFacts::new(signal(theme)),
        InputFacts::new(signal(input)),
    );
    let touch = TouchHook::new(|| {});
    let tasks = FixtureTasks(Owner::current());
    // A Rust root has no window of its own: without this one the page
    // renders into NSH's hidden host and the desktops show nothing.
    nsh_core::element::desktop::window()
        .id("main")
        .content(move || {
            let page = match state {
                State::VodEmpty
                | State::VodLoaded
                | State::VodSports
                | State::VodTrailer
                | State::VodError => mount_vod(state, tasks, kit, touch).into_element(),
                State::GuideMatched | State::GuideNoData | State::GuideFiltered => {
                    mount_guide(state, kit, touch).into_element()
                }
                State::SportsGuide
                | State::SportsLogos
                | State::SportsOverlap
                | State::SportsFootballOverlap
                | State::SportsSoccerOverlap
                | State::SportsLargeText
                | State::SportsScores
                | State::SportsDetails
                | State::SportsTeamChannels
                | State::SportsPreferredChannel
                | State::SportsBye => sports_page::mount(kit, touch, state).into_element(),
                State::SettingsGeneral
                | State::SettingsAdvanced
                | State::SettingsSports
                | State::SettingsSportsMappings
                | State::SettingsFontSize
                | State::SettingsClearHistory
                | State::SettingsPlayBar => {
                    mount_settings(state, settings, tasks, kit, touch).into_element()
                }
                State::SyncImport
                | State::SyncShare
                | State::SyncSetup
                | State::SyncProfileUnavailable
                | State::SyncRemoteSaveFailed => {
                    mount_sync(state, tasks, kit, touch).into_element()
                }
                State::RecentStrip => mount_recent_strip(kit, touch).into_element(),
            };
            view()
                .flex_1()
                .bg(rgb(theme.background.window))
                .child(page)
                .child(toast::layer(|| Placement::Bottom, |_| true))
        })
}

fn mount_vod(state: State, tasks: FixtureTasks, kit: Kit, touch: TouchHook) -> impl IntoElement {
    let has_titles = !matches!(state, State::VodEmpty);
    let cards = if has_titles {
        let mut card = vod::card("Aurora");
        card.poster = None;
        card.plot = Some("A synthetic film for trying the title details view.".into());
        vec![card]
    } else {
        Vec::new()
    };
    let port = vod::FakeVodPort(Rc::new(RefCell::new(vod::FakeVodState {
        cards,
        trailer: matches!(state, State::VodTrailer).then(|| "fakeVideo01".to_owned()),
        fail_trailer_open: matches!(state, State::VodTrailer),
        fail_next_catalog: matches!(state, State::VodError),
        ..Default::default()
    })));
    let store = VodStore::new(
        port,
        tasks,
        VodHooks {
            sports_offered: Rc::new(move || matches!(state, State::VodSports)),
            source_vods: Rc::new(move |_| {
                vec![SourceVod {
                    source: 1,
                    eligible: true,
                    imports_enabled: true,
                    has_titles,
                    ..Default::default()
                }]
            }),
            ..Default::default()
        },
    );
    store.open(Kind::Movie);
    if matches!(state, State::VodTrailer) {
        let pending = stored(true);
        effect(move || {
            if let Some(card) = store.card_at(0)
                && pending.with(std::mem::take)
            {
                untracked(|| store.select(card.key));
            }
        });
    }
    vod_view::layer(store, kit, touch, || false)
}

fn mount_guide(state: State, kit: Kit, touch: TouchHook) -> impl IntoElement {
    let port = Rc::new(FakePort::default());
    port.push_channel(SourceId(1), "pilot", "Pilot Channel");
    let feed = FeedId(1);
    let matched = matches!(state, State::GuideMatched);
    let current = if matched {
        Current {
            choice: None,
            bound: Some((feed, "pilot".into(), MatchKind::TvgId)),
            has_legacy_override: false,
        }
    } else {
        Current {
            choice: Some(Choice::NoGuide),
            bound: None,
            has_legacy_override: false,
        }
    };
    let guide_channel = |id: &str, name: &str, assigned| GuideChannel {
        feed,
        epg_channel: id.into(),
        name: Some(name.into()),
        assigned,
    };
    assert!(
        port.push_load()
            .send(LoadedGuideData {
                channels: vec![
                    guide_channel("pilot", "Pilot Channel HD", matched),
                    guide_channel("spare", "Spare Channel", false),
                ],
                feeds: vec![(feed, "Pilot Guide".into())],
                current,
            })
            .is_ok()
    );
    port.answer_choices(Applied::Now);
    let store = GuideAssignStore::new(
        Rc::clone(&port),
        Rc::clone(&port),
        LiveNoticePort,
        LiveKeyboardPort,
    );
    store.open(0);
    port.poll_tasks();
    if matches!(state, State::GuideFiltered) {
        store.set_query("Spare");
    }
    guide_assign_view::layer(store, kit, touch, || false)
}

fn mount_settings(
    state: State,
    values: Signal<Arc<Settings>>,
    tasks: FixtureTasks,
    kit: Kit,
    touch: TouchHook,
) -> impl IntoElement {
    let mut port = settings::FakeSettingsPort::new(values);
    port.advanced = matches!(state, State::SettingsAdvanced);
    let store = SettingsStore::new(
        port,
        tasks,
        LiveNoticePort,
        LiveKeyboardPort,
        settings::hooks(),
    );
    store.open();
    match state {
        State::SettingsAdvanced | State::SettingsSports | State::SettingsSportsMappings => {
            let key = if matches!(state, State::SettingsAdvanced) {
                "advanced"
            } else {
                "sports"
            };
            let index = store
                .shown_pages()
                .iter()
                .position(|page| *page == key)
                .expect("the fixture offers this page");
            store.tap_page(index);
            if matches!(state, State::SettingsSportsMappings) {
                store.tap_row(RowId::Key("sports.mappings"));
            }
        }
        State::SettingsFontSize => {
            let appearance = store
                .shown_pages()
                .iter()
                .position(|page| *page == "appearance")
                .expect("the fixture offers Appearance");
            store.tap_page(appearance);
            store.tap_row(RowId::Key("appearance.font_size"));
        }
        State::SettingsClearHistory => store.tap_row(RowId::Key("history.clear")),
        State::SettingsPlayBar => {
            let playback = store
                .shown_pages()
                .iter()
                .position(|page| *page == "playback")
                .expect("the fixture offers Playback");
            store.tap_page(playback);
        }
        _ => {}
    }
    settings_view::layer(store, kit, touch, || false)
}

/// A device without a camera, whose code is on screen on either side.
struct FixtureSyncPort {
    status: SyncStatus,
    tasks: FixtureTasks,
}

impl DeviceSyncPort for FixtureSyncPort {
    fn current_status(&self) -> SyncStatus {
        self.status.clone()
    }
    fn set_scope(&self, _scope: SyncScope) {}
    fn show_code(&self, _role: SyncRole) {}
    fn answer(&self, _id: u64, _approve: bool) {}
    fn find_devices(&self, _role: SyncRole) {}
    fn send_setup(
        &self,
        _: crate::stores::device_sync::SetupTarget,
        _: crate::stores::device_sync::Extras,
    ) -> Box<dyn FnOnce()> {
        Box::new(|| {})
    }
    fn use_code(&self, _role: SyncRole, _code: &str) {}
    fn connect(&self, _id: &str, _number: Option<String>) {}
    fn cancel(&self) {}
    fn leave(&self) {}
    fn has_text(&self) -> bool {
        idiom() != nsh_core::platform::Idiom::Tv
    }
    fn camera(&self) -> BoxFuture<CameraKind> {
        Box::pin(async { CameraKind::None })
    }
    fn take_photo(&self) -> BoxFuture<PhotoScan> {
        Box::pin(std::future::pending())
    }
    fn can_share_text(&self) -> BoxFuture<bool> {
        Box::pin(async { false })
    }
    fn share_text(&self, _text: String) -> BoxFuture<bool> {
        Box::pin(async { false })
    }
    fn copy_text(&self, _text: String) -> BoxFuture<bool> {
        Box::pin(async { true })
    }
    fn copied_text(&self) -> BoxFuture<String> {
        Box::pin(async { String::new() })
    }
    fn spawn(&self, task: BoxFuture<()>) {
        self.tasks.spawn(task);
    }
}

fn mount_sync(state: State, tasks: FixtureTasks, kit: Kit, touch: TouchHook) -> impl IntoElement {
    let share = matches!(
        state,
        State::SyncShare | State::SyncSetup | State::SyncRemoteSaveFailed
    );
    // Not a code any device accepts.
    let ticket = "PATINA-SYNC:SYNTHETIC".to_owned();
    let (phase, found) = if matches!(state, State::SyncRemoteSaveFailed) {
        (SyncPhase::Failed(SyncFailure::RemoteSaveFailed), vec![])
    } else if matches!(state, State::SyncProfileUnavailable) {
        (SyncPhase::Failed(SyncFailure::ProfileUnavailable), vec![])
    } else if share {
        let phase = SyncPhase::Sharing {
            ticket,
            device_name: Some("Synthetic desk".into()),
            request: None,
        };
        (phase, vec!["Living room TV"])
    } else {
        let phase = SyncPhase::Receiving {
            ticket,
            device_name: "Synthetic desk".into(),
            number: Some("123456".into()),
        };
        (phase, vec!["Synthetic study", "Synthetic tablet"])
    };
    let store = DeviceSyncStore::new(Rc::new(FixtureSyncPort {
        status: SyncStatus {
            phase,
            scope: SyncScope::default(),
            nearby: found
                .into_iter()
                .map(|name| SyncDevice {
                    id: name.into(),
                    device_name: name.into(),
                })
                .collect(),
            searching: true,
        },
        tasks,
    }));
    if share {
        store.open_share();
        if matches!(state, State::SyncSetup) {
            use crate::stores::device_sync::{SyncCategory, SyncFocus};
            store.press(&SyncFocus::Toggle(SyncCategory::Guide));
            store.press(&SyncFocus::Toggle(SyncCategory::Profile));
        }
    } else {
        store.open_import();
    }
    device_sync_view::layer(store, kit, touch, || false)
}

/// A TV's recently watched strip over a live channel (its video is the
/// page's background): TV Guide, the channels watched before it, Clear.
/// OK on a channel plays it: it leaves the strip, and the one it replaced
/// comes first. Clear empties the list. The strip opens again whenever it
/// closes, for its picture.
fn mount_recent_strip(kit: Kit, touch: TouchHook) -> impl IntoElement {
    use crate::stores::fakes::play_bar::{FakePlayBarPort, FakePlayBarState, hooks, live_kind};
    use crate::stores::play_bar::{PlayBarCommand, PlayBarHooks, PlayBarStore, StripPick};
    use iptv_core::guide::{Schedule, SyntheticSchedule};

    // Newest first; the first is the one on screen.
    let watched = signal(vec![
        3_usize, 12, 7, 1, 20, 5, 16, 9, 14, 2, 11, 18, 4, 8, 6, 10, 13,
    ]);
    let state = Rc::new(FakePlayBarState::default());
    state.drop_timeouts.set(true);
    let store = PlayBarStore::new(
        FakePlayBarPort { state },
        PlayBarHooks {
            playing_channel: Rc::new(move || watched.with(|w| w.first().copied())),
            playing_kind: Rc::new(move || live_kind(watched.with(|w| w.first().copied()))),
            channel_name: Rc::new(|channel| SyntheticSchedule.channel_name(channel)),
            recent_channels: Rc::new(move || watched.get()),
            strip_picked: Rc::new(move |pick| match pick {
                StripPick::Channel(channel) => watched.update(|w| {
                    w.retain(|&c| c != channel);
                    w.insert(0, channel);
                }),
                StripPick::Clear => watched.update(|w| w.truncate(1)),
                StripPick::Guide | StripPick::Hub | StripPick::Game(_) => {}
            }),
            ..hooks()
        },
    );
    store.bind_strip();
    effect(move || {
        if !store.strip_open() {
            untracked(|| store.command(PlayBarCommand::OpenStrip));
        }
    });
    view()
        .flex_1()
        .child(crate::playback::play_bar::layer(store, kit, touch, || {
            false
        }))
}
