//! Coordinates the main-window Sports destination with runtime and player services.

mod artwork;
mod reminder_permission;

use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
    time::Duration,
};

use futures_util::{StreamExt, stream};
use iptv_core::sports::leagues::Schedule;
use iptv_core::sports::reminders::Reminder;
use iptv_core::sports::{EventKey, EventStatus, Interval, LeagueKey, WatchOption};
use iptv_import::CancelToken;
use iptv_presentation::search::{SportsHit, SportsWatch};
use iptv_presentation::sports::channel_row::{self, Press};
use iptv_presentation::sports::{GroupKey, Panel, Scores};
use iptv_runtime::inspection::InspectionControl;
use iptv_runtime::sports::fixtures::{FixtureConsent, FixtureError, FixtureScope};
use iptv_runtime::sports::{ReminderTime, SportsOption, SportsSnapshot};
use iptv_settings::{Value, keys::SPORTS_ESPN_FIXTURES};
use nsh_core::prelude::*;

use crate::kit::i18n::tr;
use crate::root::sports_tune::{
    SportsPlaybackAction, can_add_to_multiview, playing_action, select_multiview,
};
use crate::stores::sports::{
    Choice, FixtureRequests, Hooks, OpenEventFrom, PlaybackIntent, REMINDER_LEAD_MINUTES,
    ReminderEdit, Snapshot, SportsStore,
};
use crate::stores::surfaces::{Surface, SurfacesStore};
use crate::stores::window::WindowSet;

#[derive(Clone, Copy)]
struct SearchIndex(Signal<Option<Rc<SportsSnapshot>>>);

/// The main window, for a player window whose protection questions about
/// playback the main window answers.
#[derive(Clone, Copy)]
struct MainWindow(Owner);

/// Makes `local` a player window of `main`: its protection questions about
/// playback are answered by the main window.
pub(crate) fn follow_main_window(local: Owner, main: Owner) {
    local.run(|| provide_context(MainWindow(main)));
}

/// The main window's owner, asked from a player window. The main window
/// itself has none: it is the owner of the answer.
pub(crate) fn main_window(ui: Owner) -> Option<Owner> {
    ui.run(use_context::<MainWindow>).map(|main| main.0)
}

#[derive(Clone, Copy)]
struct SportsPreference {
    enabled: Signal<bool>,
    watch_enabled: bool,
}

pub(crate) fn mappings_changed(ui: Owner) {
    if let Some(store) = ui.run(use_context::<SportsStore>) {
        store.restore_organization(None, true);
        store.reload();
    }
}

pub(crate) fn store(ui: Owner) -> Option<SportsStore> {
    let preference = ui.run(use_context::<SportsPreference>)?;
    preference
        .enabled
        .get()
        .then(|| ui.run(use_context::<SportsStore>))
        .flatten()
}

pub(crate) fn offered(ui: Owner) -> bool {
    store(ui).is_some()
        && crate::root::player::surface(ui) == Some(0)
        && crate::root::shared::library_catalog_shown(ui)
}

pub(crate) fn fixture_explore_offered(ui: Owner) -> bool {
    store(ui).is_some()
        && crate::wiring::runtime_owner::runtime().sports_fixture_provider_supported()
}

pub(crate) fn exploring(ui: Owner) -> bool {
    store(ui).is_some_and(SportsStore::exploring)
}

pub(crate) fn explore(ui: Owner) {
    if fixture_explore_offered(ui)
        && let Some(store) = store(ui)
    {
        let runtime = crate::wiring::runtime_owner::runtime();
        sync_fixture_preference(store, &runtime, ui.run(use_context::<SportsPreference>));
        sync_entry_time(store, crate::kit::clock::wall_unix());
        restore_preview_mode(ui);
        store.explore();
    }
}

/// Search offers Sports in the main window only: a player window is
/// display-only for Sports and never acts on the main window's hub.
pub(crate) fn search_offered(ui: Owner) -> bool {
    crate::root::player::surface(ui) == Some(0) && (offered(ui) || exploring(ui))
}

pub(crate) fn watch_notice_allowed(ui: Owner) -> bool {
    use crate::stores::sports::Pane;
    store(ui)
        .is_some_and(|store| !matches!(store.pane(), Pane::StartOver(..) | Pane::FixtureConsent(_)))
}

fn live_banner_channel(ui: Owner) -> Option<usize> {
    if crate::root::chrome::mode(ui) != crate::ViewMode::Fullscreen
        || crate::playback::on_demand::replay_controls(ui)
    {
        return None;
    }
    crate::root::player::playing(ui)
}

/// The ordinary player banner's current listing carries verified Sports evidence.
pub(crate) fn verified_live_listing(ui: Owner) -> bool {
    let (Some(preference), Some(channel), Some(SearchIndex(index))) = (
        ui.run(use_context::<SportsPreference>),
        live_banner_channel(ui),
        ui.run(use_context::<SearchIndex>),
    ) else {
        return false;
    };
    if !preference.enabled.get()
        || !preference.watch_enabled
        || crate::playback::browse_playback::pending_channel(ui).is_some_and(|to| to != channel)
    {
        return false;
    }
    crate::root::shared::guide_data(ui);
    let minute = crate::root::guide::focus_now(ui);
    index.with(|snapshot| {
        snapshot.as_ref().is_some_and(|snapshot| {
            crate::wiring::runtime_owner::runtime().sports_has_verified_live_listing(
                snapshot,
                channel,
                minute,
                now_unix(),
            )
        })
    })
}

/// A desktop player window follows Settings → Sports like the main window:
/// it shares the main window's Sports preference, store and search index,
/// and the listing classifier that reads them. The hub and games over
/// video (`sports_watch`) stay with the main window.
pub(crate) fn share_with(parent: Owner, local: Owner) {
    let preference = parent.run(use_context::<SportsPreference>);
    let index = parent.run(use_context::<SearchIndex>);
    let store = parent.run(use_context::<SportsStore>);
    local.run(|| {
        if let Some(preference) = preference {
            provide_context(preference);
        }
        if let Some(index) = index {
            provide_context(index);
        }
        if let Some(store) = store {
            provide_context(store);
            crate::kit::listing_labels::provide_sports_scores(
                move |event| store.scores(Some(event)),
                move || crate::root::sports_watch::score_privacy(local),
                move |title| store.snapshot().programme_teams.hides(title),
            );
        }
    });
}

/// The hub is on screen in this window. Only the main window has a hub: a
/// player window sharing the store never counts the main window's.
pub(crate) fn visible(ui: Owner) -> bool {
    crate::root::player::surface(ui) == Some(0)
        && store(ui).is_some_and(|store| store.is_open())
        && crate::root::chrome::mode(ui) == crate::ViewMode::Guide
}

/// Whether Back from the video goes to the Sports hub: the hub is open under
/// it, or it shows a game started there.
pub(crate) fn preview_waits(ui: Owner) -> bool {
    // Back in a player window never follows the main window's open hub.
    crate::root::player::surface(ui) == Some(0)
        && store(ui).is_some_and(|store| {
            store.is_open() || (crate::root::sports_watch::hub_game(ui).is_some() && offered(ui))
        })
}

/// Back from full screen: to the Sports hub, with the video carrying on
/// in its preview, while the hub is open or a game started from it plays
/// (`sports_watch`). The hub focuses the game playing.
pub(crate) fn restore_preview(ui: Owner) -> bool {
    if !preview_waits(ui) {
        return false;
    }
    let Some(store) = store(ui) else {
        return false;
    };
    let playing = crate::root::sports_watch::returns_to_hub(ui);
    if !store.is_open() {
        open_hub(ui, false);
    }
    crate::root::sports_watch::abandon(ui);
    restore_preview_mode(ui);
    if let Some(event) = playing {
        store.focus_event(None, &event);
    }
    true
}

/// Reopens the game and its panel after browsing its guide listings.
pub(crate) fn return_from_game_guide(ui: Owner, event: EventKey) {
    open_hub(ui, false);
    if let Some(store) = store(ui)
        && store.focus_event(None, &event)
    {
        store.show_details(event, false);
    }
}

pub(crate) fn open(ui: Owner) {
    open_hub(ui, true);
}

fn open_hub(ui: Owner, focus_followed: bool) {
    if offered(ui)
        && let Some(store) = store(ui)
    {
        crate::guide::lists::forgo_preview(ui);
        let runtime = crate::wiring::runtime_owner::runtime();
        sync_fixture_preference(store, &runtime, ui.run(use_context::<SportsPreference>));
        if focus_followed {
            sync_entry_time(store, now_unix());
        }
        restore_preview_mode(ui);
        store.show(focus_followed);
    }
}

fn sync_entry_time(store: SportsStore, now: i64) {
    if !store.is_open()
        && let Some((today, window)) = crate::kit::clock::sports_windows(now, Schedule::overview())
    {
        batch(|| store.set_time(now, today, window));
    }
}

fn sync_fixture_preference(
    store: SportsStore,
    runtime: &iptv_runtime::Runtime,
    preference: Option<SportsPreference>,
) -> bool {
    let supported = runtime.sports_fixture_provider_supported();
    let enabled = supported
        && preference.is_some_and(|pref| pref.enabled.get_untracked())
        && runtime.setting_flag(SPORTS_ESPN_FIXTURES);
    let consent = if enabled {
        FixtureConsent::OptedIn
    } else {
        FixtureConsent::Disabled
    };
    let revoked = !enabled && store.fixtures().enabled;
    runtime.set_sports_fixture_consent(consent);
    store.configure_fixtures(supported, enabled);
    revoked
}

/// Opens the game a search result named, once its route is pushed. A hub
/// opened only to host the game goes with it on Back. Returns `false` when
/// the game cannot be opened: the caller closes the route and the search
/// resumes where it was.
fn open_game_from_search(ui: Owner, surfaces: SurfacesStore, event: &EventKey) -> bool {
    let Some(store) = store(ui).filter(|store| search_offered(ui) && store.event(event).is_some())
    else {
        return false;
    };
    if !store.is_open() {
        open_hub(ui, false);
        if !store.is_open() {
            return false;
        }
        surfaces.open_together([Surface::Sports, Surface::Game(event.clone())]);
    }
    store.open_event(event, OpenEventFrom::Search)
}

/// Opens the game of each `Game` route pushed, once.
fn open_games_from_search(ui: Owner, surfaces: SurfacesStore) {
    let handled = stored(None::<EventKey>);
    effect(move || {
        let game = surfaces.game();
        untracked(|| {
            if handled.replace(game.clone()) == game {
                return;
            }
            if let Some(event) = game
                && !open_game_from_search(ui, surfaces, &event)
            {
                surfaces.close_game();
            }
        });
    });
}

/// Opens the event supplied by the notification handler's current owner query.
pub(crate) fn open_reminder(ui: Owner, snapshot: SportsSnapshot, event: &EventKey) {
    let Some(store) = store(ui) else { return };
    let runtime = crate::wiring::runtime_owner::runtime();
    if offered(ui) {
        open_hub(ui, false);
    } else if fixture_explore_offered(ui) && runtime.sports_fixtures_enabled() {
        explore(ui);
    } else {
        return;
    }
    let Some(SearchIndex(index)) = ui.run(use_context::<SearchIndex>) else {
        return;
    };
    let now = crate::kit::clock::wall_unix();
    let Some((today, window)) = crate::kit::clock::sports_windows(now, Schedule::overview()) else {
        return;
    };
    store.set_time(now, today, window);
    let mut snapshot = snapshot;
    if snapshot.guide_read_failed() || store.follow_revision() > 0 {
        snapshot.follows = store.snapshot().follows.clone();
    }
    let available = std::env::var_os("PATINA_SPORTS_WATCH").is_none_or(|value| value != "0");
    publish_snapshot(store, index, &runtime, snapshot, window, now, available);
    store.open_event(event, OpenEventFrom::Reminder);
}

/// Fills the Search index the windows share, as a published snapshot does.
#[cfg(test)]
pub(crate) fn set_search_index_for_test(ui: Owner, snapshot: SportsSnapshot) {
    let SearchIndex(index) = ui
        .run(use_context::<SearchIndex>)
        .expect("a window with Sports has a search index");
    index.set(Some(Rc::new(snapshot)));
}

/// The saved reminders on the same game as the one with `key`: the key of
/// every preference whose event is shown as that game, `key` included. `None`
/// when no saved reminder has `key`.
fn reminders_on_one_game(
    links: &iptv_core::sports::identity::EventLinks,
    prefs: &[Reminder],
    key: &iptv_core::sports::reminders::ReminderKey,
) -> Option<Vec<iptv_core::sports::reminders::ReminderKey>> {
    let game = links.game_of(&prefs.iter().find(|pref| &pref.key == key)?.event);
    Some(
        prefs
            .iter()
            .filter(|pref| links.game_of(&pref.event) == game)
            .map(|pref| pref.key.clone())
            .collect(),
    )
}

pub(crate) fn search_matches(ui: Owner, query: &str) -> Vec<SportsHit> {
    if crate::root::player::surface(ui) != Some(0) {
        return Vec::new();
    }
    let Some(SearchIndex(index)) = ui.run(use_context::<SearchIndex>) else {
        return Vec::new();
    };
    let (runtime, now) = ui.run(|| (crate::wiring::runtime_owner::runtime(), now_unix()));
    index.with(|index| {
        let Some(index) = index else {
            return Vec::new();
        };
        let events: Vec<_> = index.search(query).into_iter().take(200).collect();
        let mut watches = BTreeMap::new();
        for event in &events {
            watches.insert(&event.key, (*event, SportsWatch::Unlisted));
        }
        for choice in &index.options {
            if let Some((event, watch)) = watches.get_mut(&choice.option.event) {
                *watch = watch.consider(event, &choice.option, now, || {
                    runtime.sports_can_start_over(choice, now)
                });
            }
        }
        let mut aliases = index.links.aliases_by_game();
        aliases.retain(|game, _| watches.contains_key(game));
        events
            .into_iter()
            .map(|event| SportsHit {
                event: event.clone(),
                event_label: index
                    .fixture_event_label(&event.key)
                    .filter(|label| !iptv_presentation::sports::looks_scored(label))
                    .map(str::to_owned),
                aliases: aliases
                    .remove(&event.key)
                    .map(|originals| originals.into_iter().cloned().collect())
                    .unwrap_or_default(),
                roles: index.venue_roles(&event.key).try_into().unwrap_or_default(),
                watch: watches
                    .get(&event.key)
                    .map(|(_, watch)| *watch)
                    .unwrap_or_default(),
            })
            .collect()
    })
}

fn restore_preview_mode(ui: Owner) {
    crate::root::chrome::apply(
        ui,
        crate::root::chrome::ChromeCommand::ApplyMode(crate::kit::mode::Action::Restore(
            crate::ViewMode::Guide,
        )),
    );
}

/// Installs dormant owner-bound Sports state on supported main windows.
pub(crate) fn install(ui: Owner, runtime: Rc<iptv_runtime::Runtime>) -> Option<SportsStore> {
    if !crate::host::sports_supported() {
        return None;
    }
    let surfaces = ui
        .run(WindowSet::lookup)
        .main(|stores| stores.surfaces)
        .expect("the main window provides its surfaces before Sports installs");
    #[cfg(feature = "test-support")]
    let espn_fixtures = if std::env::var("PATINA_TEST_SPORTS_FIXTURES").as_deref() == Ok("0") {
        // The disclosure journey supplies a saved off preference.
        runtime.configure_espn_sports()
    } else {
        crate::test_support::sports_setup_fixture::install(&runtime);
        false
    };
    #[cfg(not(feature = "test-support"))]
    let espn_fixtures = runtime.configure_espn_sports();
    let artwork = if espn_fixtures {
        artwork::Artwork::configured(Rc::clone(&runtime))
    } else {
        None
    };
    let watch_enabled = std::env::var_os("PATINA_SPORTS_WATCH").is_none_or(|value| value != "0");
    let index = signal(None::<Rc<SportsSnapshot>>);
    provide_context(SearchIndex(index));
    let preference = SportsPreference {
        enabled: signal(crate::host::sports_enabled(&runtime.settings())),
        watch_enabled,
    };
    provide_context(preference);
    let refresh_search = move || crate::root::search::refresh_sports(ui);
    let clear_fixture_search = move || {
        index.set(None);
        refresh_search();
    };
    let owner = stored(None::<SportsStore>);
    let reminders = signal(Vec::<Reminder>::new());
    let reminder_permission = reminder_permission::Permission::new(ui, preference.enabled);
    let editing_reminder = stored(false);
    let reminder_revision = stored(0_u64);
    let cancel = Rc::new(RefCell::new(None::<CancelToken>));
    let now = now_unix();
    let (today, window) = crate::kit::clock::sports_windows(now, Schedule::overview())?;
    let follows_runtime = Rc::clone(&runtime);
    let organization_runtime = Rc::clone(&runtime);
    let guide_runtime = Rc::clone(&runtime);
    let switch_runtime = Rc::clone(&runtime);
    let favorite_runtime = Rc::clone(&runtime);
    let guide_runtime_for_answers = Rc::clone(&runtime);
    let fixture_runtime = Rc::clone(&runtime);
    let reminder_runtime = Rc::clone(&runtime);
    let delivery_runtime = Rc::clone(&runtime);
    let channel_runtime = Rc::clone(&runtime);
    let retained_final_cutoff = signal(None);
    let hooks = Hooks {
        final_cutoff_changed: Some(Rc::new(move |cutoff| retained_final_cutoff.set(cutoff))),
        fixture_directory: iptv_core::sports::leagues::LEAGUES
            .iter()
            .filter(|league| iptv_runtime::sports::league_enabled(league.key))
            .map(|league| {
                let key = iptv_core::sports::LeagueKey(league.key.to_owned());
                let teams = iptv_runtime::sports::listed_teams(&key, league.schedule.empty_rows);
                (key, teams)
            })
            .filter(|(_, teams)| !teams.is_empty())
            .collect(),
        agenda: crate::kit::layout::sports_agenda,
        espn_fixtures,
        team_image: artwork.clone().map(|artwork| {
            Rc::new(move |team, dark| artwork.source(SearchIndex(index), team, dark)) as Rc<_>
        }),
        spawn: Rc::new(crate::wiring::tasks::spawn_in_app),
        play: Rc::new(move |option, action, fullscreen| {
            let rejected_key = option.event.clone();
            let origin = owner.with(|store| store.map(SportsStore::focus));
            let rejected = move || {
                if let Some(Some(store)) = owner.try_with(|value| *value) {
                    if let Some(origin) = origin {
                        store.restore_focus(origin);
                    }
                    store.show_details(rejected_key, true);
                    store.reload();
                }
            };
            let choice = find_choice(index, &option);
            if watch_enabled && let Some(choice) = choice {
                crate::root::sports_watch::watch(
                    ui,
                    choice,
                    match action {
                        PlaybackIntent::Live => SportsPlaybackAction::WatchLive,
                        PlaybackIntent::StartOver => SportsPlaybackAction::StartOver,
                    },
                    crate::root::sports_watch::From::Hub { fullscreen },
                    rejected,
                );
            } else {
                rejected();
            }
        }),
        switch: Rc::new(move |option| {
            let known = find_choice(index, &option).is_some();
            if known && option.confirms_live(&option.event, now_unix()) {
                iptv_runtime::data::switch_to(
                    &switch_runtime,
                    iptv_runtime::model::SourceId(option.channel.source),
                );
            }
        }),
        hide_playback_results: Rc::new(move || super::sports_watch::game_panel_hides_results(ui)),
        replay_event: Rc::new(move || super::sports_watch::protected_replay_event(ui)),
        playing: Rc::new(move |option| {
            // The admission facts are read synchronously. Watch the player's
            // publication too so the hub hint changes when the preview plays.
            let player = crate::root::player::try_player(ui)?;
            player.main().health.with(|_| ());
            find_choice(index, option)
                .and_then(|choice| playing_action(ui, &choice))
                .map(|action| match action {
                    SportsPlaybackAction::WatchLive => PlaybackIntent::Live,
                    SportsPlaybackAction::StartOver => PlaybackIntent::StartOver,
                })
        }),
        can_multiview: Rc::new(move |option| {
            find_choice(index, option).is_some_and(|choice| can_add_to_multiview(ui, &choice))
        }),
        add_multiview: Rc::new(move |option| {
            let Some(choice) = find_choice(index, &option) else {
                return;
            };
            let event = option.event;
            let origin = owner.with(|store| store.map(SportsStore::focus));
            select_multiview(ui, choice, move || {
                if let Some(Some(store)) = owner.try_with(|store| *store) {
                    if let Some(origin) = origin {
                        store.restore_focus(origin);
                    }
                    store.show_details(event, true);
                    store.reload();
                }
            });
        }),
        can_record: Rc::new(move |option| {
            find_choice(index, option)
                .is_some_and(|choice| crate::root::recordings::sports_recordable(ui, &choice))
        }),
        record: Rc::new(move |option| {
            if let Some(choice) = find_choice(index, &option) {
                crate::root::recordings::record_sports(ui, choice);
            }
        }),
        reminders: Rc::new(move || reminders.get()),
        reminder_delivery: Rc::new(move || delivery_runtime.sports_reminder_delivery()),
        reminder_permission: Rc::new(move || reminder_permission.status()),
        enable_reminder_notifications: Rc::new(move || reminder_permission.enable(ui)),
        edit_reminder: Rc::new(move |edit| {
            if editing_reminder.with(|busy| std::mem::replace(busy, true)) {
                return;
            }
            reminder_revision.with(|revision| *revision = revision.wrapping_add(1));
            let runtime = Rc::clone(&reminder_runtime);
            crate::wiring::tasks::spawn_in_app(async move {
                let saved = match edit {
                    ReminderEdit::Add(event, league, time) => runtime
                        .upsert_sports_reminder(
                            event,
                            REMINDER_LEAD_MINUTES * 60,
                            time.interval(),
                            now_unix(),
                        )
                        .await
                        .map(|reminder| ReminderOutcome::Added(reminder, league, time)),
                    ReminderEdit::Cancel(key) => {
                        let keys = index
                            .with(|snapshot| {
                                let snapshot = snapshot.as_ref()?;
                                reminders.with(|prefs| {
                                    reminders_on_one_game(&snapshot.links, prefs, &key)
                                })
                            })
                            .unwrap_or_else(|| vec![key]);
                        runtime
                            .cancel_sports_reminders(keys.clone())
                            .await
                            .map(|()| ReminderOutcome::Canceled(keys))
                    }
                };
                if !ui.is_live() {
                    return;
                }
                ui.run(|| {
                    editing_reminder.with(|busy| *busy = false);
                    apply_reminder_edit(ui, reminders, reminder_permission, saved);
                });
            });
        }),
        cancel_play: Rc::new(move || crate::root::sports_watch::abandon_unstarted(ui)),
        library_catalog_shown: Rc::new(move || {
            crate::root::shared::library_catalog_shown_untracked(ui)
        }),
        rail_items: Rc::new(move || crate::guide::lists::rail(ui)),
        open_destination: Rc::new(move |item| {
            if item == iptv_presentation::browse::RailItem::Settings && exploring(ui) {
                crate::root::settings_screen::open_sports(ui);
                return;
            }
            surfaces.close(&Surface::Search);
            crate::guide::lists::open_groups(ui);
            if item != iptv_presentation::browse::RailItem::Tv {
                crate::guide::lists::open(ui, item);
            }
        }),
        return_rail: Rc::new(move || {
            crate::guide::lists::open_rail(ui, Some(iptv_presentation::browse::RailItem::Sports));
        }),
        open_guide: Rc::new(move |event| {
            surfaces.close(&Surface::Search);
            // From a game's panel over full-screen video: the guide over
            // the video, as the play bar's TV guide opens it.
            if untracked(|| crate::root::chrome::mode(ui)) == crate::ViewMode::Fullscreen {
                crate::playback::player_keys::press_quick(
                    ui,
                    iptv_presentation::panels::QuickAction::Guide,
                );
            }
            let snapshot = index.get_untracked();
            crate::guide::lists::look_for_game(ui, event, snapshot.as_deref(), now_unix());
        }),
        forget_answer: Rc::new(move |option| {
            crate::root::sports_watch::unconfirm(ui, &option.event, &option.channel);
        }),
        favorite_channel: Rc::new(move |option| {
            crate::root::shared::with_favorites(ui, |_| ());
            favorite_runtime.sports_channel_favorite(&option.channel)
        }),
        confirmed_guide_channels: Rc::new(move |event| {
            let runtime = &guide_runtime_for_answers;
            let schedule = runtime.schedule();
            index.with(|snapshot| {
                let Some(snapshot) = snapshot.as_ref() else {
                    return Vec::new();
                };
                let now = now_unix();
                let Some(window) = event.interval.and_then(|interval| {
                    Interval::new(interval.start(), interval.end().max(now.saturating_add(1)))
                }) else {
                    return Vec::new();
                };
                let mut candidates = snapshot.sports_guide_options(event, window);
                candidates.sort_by_key(|candidate| !candidate.option.airing.contains(now));
                candidates
                    .into_iter()
                    .map(|candidate| candidate.option)
                    .filter_map(|option| {
                        if !crate::root::sports_watch::is_confirmed(
                            ui,
                            &option.event,
                            &option.channel,
                        ) {
                            return None;
                        }
                        let row = runtime.sports_guide_channel(&option, &*schedule)?;
                        if !schedule.channel_usable(row) {
                            return None;
                        }
                        Some(Choice {
                            number: Some(schedule.channel_number(row)),
                            plays: snapshot.channel_plays(&option.channel),
                            option,
                            source: String::new(),
                            in_schedule: true,
                            start_over: false,
                            listing: None,
                        })
                    })
                    .collect()
            })
        }),
        confirmed: Rc::new(move |option| {
            crate::root::sports_watch::is_confirmed(ui, &option.event, &option.channel)
        }),
        refresh_guide: Rc::new(move || {
            if !iptv_runtime::data::update_guide_now(&guide_runtime, Box::new(|| {})) {
                crate::wiring::navigation::guide_sources(
                    ui,
                    crate::root::shared::library_shown_untracked(ui),
                );
            }
        }),
        fixture_consent: Rc::new(move || {
            if let Err(error) =
                fixture_runtime.set_setting(SPORTS_ESPN_FIXTURES.as_str(), Value::Bool(true))
            {
                let message = if matches!(error, iptv_runtime::model::SaveError::ParentalLocked) {
                    crate::kit::i18n::tr("Unlock parental controls before changing settings")
                } else {
                    crate::kit::settings_words::save_failure(
                        iptv_runtime::model::SaveFailure::NotPublished,
                    )
                };
                crate::kit::toast::notify(message);
                return false;
            }
            if let Some(store) = owner.with(|value| *value)
                && sync_fixture_preference(store, &fixture_runtime, Some(preference))
            {
                clear_fixture_search();
            }
            true
        }),
        add_playlist: Rc::new(move || {
            if let Some(wizard) = ui
                .run(crate::stores::window::WindowSet::lookup)
                .main(|main| main.wizard)
            {
                wizard.send(iptv_presentation::wizard::WizardEvent::Tap(
                    iptv_presentation::wizard::Target::AddPlaylist,
                ));
            }
        }),
        organization: None,
        watch_cup: Rc::new(move |cup| crate::root::sports_watch::watch_club_listing(ui, cup)),
        channel_available: Rc::new(move |channel| {
            let _ = crate::root::shared::data_version(ui);
            if !channel_runtime.parental_allowed(&iptv_core::parental::Target::live(
                channel.source,
                &channel.channel,
            )) {
                return Some(false);
            }
            let schedule = channel_runtime.schedule();
            let identity = iptv_search::ChannelId::in_source(
                channel.source,
                &channel.incarnation,
                &channel.channel,
            );
            if let Some(row) = channel_runtime.resolve_search_channel(&identity, &*schedule) {
                return Some(schedule.channel_usable(row));
            }
            // Only choices from another playlist can offer a playlist switch.
            channel_runtime
                .shown_sources()
                .iter()
                .any(|source| source.0 == channel.source)
                .then_some(false)
        }),
        watch: Rc::new(move |option, action| {
            watch_now(ui, owner, index, watch_enabled, option, action);
        }),
        fullscreen: Rc::new(move || {
            crate::root::sports_watch::leave_pending(
                ui,
                crate::root::sports_watch::Next::ReturnToVideo,
            );
        }),
        save_organization: Rc::new(move |preferences| {
            let runtime = Rc::clone(&organization_runtime);
            Box::pin(async move {
                let saved = runtime
                    .save_sports_browse_preferences(preferences)
                    .await
                    .is_ok();
                if !saved && ui.is_live() {
                    ui.run(|| crate::kit::toast::notify(tr("Could not save Sports layout")));
                }
                saved
            })
        }),
        follow: Rc::new(move |follow, state| {
            let runtime = Rc::clone(&follows_runtime);
            Box::pin(async move { runtime.set_sports_follow(follow, state).await.ok() })
        }),
    };
    let store = SportsStore::new(hooks, surfaces, now, today, window);
    owner.with(|value| *value = Some(store));
    provide_context(store);
    open_games_from_search(ui, surfaces);
    // After the store: the games over video read it.
    crate::root::sports_watch::provide(ui);
    crate::kit::listing_labels::provide_sports_scores(
        move |event| store.scores(Some(event)),
        move || crate::root::sports_watch::score_privacy(ui),
        move |title| store.snapshot().programme_teams.hides(title),
    );
    effect({
        let runtime = Rc::clone(&runtime);
        move || {
            crate::root::shared::settings_version(ui);
            untracked(|| {
                batch(|| {
                    let enabled = crate::host::sports_enabled(&runtime.settings());
                    if enabled != preference.enabled.get_untracked() {
                        preference.enabled.set(enabled);
                        if !enabled {
                            crate::root::sports_watch::leave_pending(
                                ui,
                                crate::root::sports_watch::Next::Disabled,
                            );
                            if store.is_open() {
                                store.close();
                            }
                        }
                        crate::wiring::runtime_events::sports_reminders::refresh(ui);
                    }
                    if sync_fixture_preference(store, &runtime, Some(preference)) {
                        clear_fixture_search();
                    }
                })
            });
        }
    });

    let guide_minute = computed(move || crate::root::guide::focus_now(ui));
    effect(move || {
        guide_minute.get();
        crate::root::shared::guide_data(ui);
        if let Some(snapshot) = index.get() {
            untracked(|| crate::guide::lists::refresh_game_guide(ui, &snapshot, now_unix()));
        }
    });

    // The token must outlive disposal of UI-owned signals and handles.
    cleanup({
        let cancel = Rc::clone(&cancel);
        let runtime = Rc::clone(&runtime);
        let artwork = artwork.clone();
        move || {
            runtime.set_sports_fixtures_visible(false);
            if let Some(artwork) = artwork {
                artwork.retire();
            }
            if let Some(token) = cancel.borrow_mut().take() {
                token.cancel();
            }
        }
    });
    let query_bucket = computed(move || {
        crate::root::guide::focus_now(ui);
        let live_fixtures = store.fixtures().espn
            && store.fixtures().enabled
            && store
                .snapshot()
                .events
                .iter()
                .any(|event| event.status == iptv_core::sports::EventStatus::Live);
        let interval = if live_fixtures { 60 } else { 300 };
        (interval, now_unix().div_euclid(interval))
    });
    let foreground = computed(|| lifecycle() != nsh_core::platform::Lifecycle::Background);
    let sports_now = move || {
        if store.exploring() {
            crate::kit::clock::wall_unix()
        } else {
            now_unix()
        }
    };
    let final_cutoff = computed(move || {
        if visible(ui) && foreground.get() {
            retained_final_cutoff.get()
        } else {
            None
        }
    });
    let wake = stored(None::<Spawned<()>>);
    effect(move || {
        if let Some(task) = wake.replace(None) {
            task.cancel();
        }
        let Some(cutoff) = final_cutoff.get() else {
            return;
        };
        let delay = untracked(|| {
            if store.exploring() || crate::wiring::runtime_owner::schedule().follows_wall_clock() {
                Duration::from_secs(cutoff.max(0) as u64)
                    .saturating_sub(crate::kit::clock::wall_time())
            } else {
                Duration::from_secs(cutoff.saturating_sub(sports_now()).max(0) as u64)
            }
        });
        // The retained row changes on the clock boundary without a provider refresh.
        wake.replace(Some(set_timeout(delay, move || {
            wake.replace(None);
            let now = sports_now();
            if let Some((today, window)) =
                crate::kit::clock::sports_windows(now, Schedule::overview())
            {
                store.set_time(now, today, window);
            }
        })));
    });
    let game_guide_league = computed(move || {
        crate::root::guide::facts(ui)?
            .game_guide
            .map(|guide| guide.event.league.clone())
    });
    // Over video, the strip's live games and a game's banner read the same
    // snapshot: it stays fresh while a game plays or the strip is open.
    let over_video = computed(move || {
        crate::root::sports_watch::playing(ui)
            || crate::root::play_bar::strip_open(ui)
            || ui
                .run(WindowSet::lookup)
                .menu()
                .is_some_and(|menu| menu.sports_panel().is_some())
    });
    let fixture_visible = computed(move || {
        (visible(ui) || game_guide_league.get().is_some() || over_video.get())
            && foreground.get()
            && !crate::root::settings_screen::is_open(ui)
    });
    // Video uses the overview scope, regardless of the last league browsed
    // in the hub. A playing game or its open panel keeps its own league fresh.
    let fixture_group = computed(move || visible(ui).then(|| store.focus().group));
    let video_leagues = computed(move || {
        let playing = crate::root::sports_watch::details_event(ui);
        let details = ui
            .run(WindowSet::lookup)
            .menu()
            .and_then(|menu| menu.sports_panel())
            .and_then(|(panel, _)| match panel {
                Panel::Game { event, .. }
                | Panel::Team {
                    game: Some(event), ..
                } => Some(event),
                _ => None,
            });
        playing
            .into_iter()
            .chain(details)
            .filter_map(|key| store.event(&key).map(|event| event.league))
            .chain(game_guide_league.get())
            .collect::<BTreeSet<_>>()
    });
    // Score opt-in can also refresh the focused game's league in a hub overview.
    let score_league = computed(move || match fixture_group.get()? {
        GroupKey::League(_) => None,
        _ if store.scores(None) == Scores::Visible => {
            store.event(&store.focus().event?).map(|event| event.league)
        }
        _ => None,
    });
    let follows = computed(move || store.snapshot().follows.clone());
    let search_open = computed(move || surfaces.is_top(&Surface::Search));
    if let Some(artwork) = artwork {
        effect(move || {
            let visible = visible(ui) && fixture_visible.get() && !search_open.get();
            artwork.update(store.fixtures().enabled, visible);
        });
    }
    let active = computed(move || {
        let browsing = visible(ui)
            || game_guide_league.get().is_some()
            || search_open.get() && !crate::root::search::picking(ui)
            || over_video.get();
        browsing && foreground.get() && search_offered(ui)
    });
    // The TV banner needs the same listing evidence during ordinary live video.
    let live_banner = computed(move || {
        watch_enabled
            && live_banner_channel(ui).is_some()
            && crate::shell::keymap::strip_offered()
            && foreground.get()
            && offered(ui)
    });
    // Saved clubs can warm the fixture cache before the hub or guide opens.
    effect({
        let runtime = Rc::clone(&runtime);
        move || {
            if store.fixtures().enabled {
                let runtime = Rc::clone(&runtime);
                let revision = store.follow_revision();
                crate::wiring::tasks::spawn_in_app(async move {
                    if let Ok(follows) = runtime.list_sports_follows().await
                        && ui.is_live()
                    {
                        store.restore_follows(revision, follows);
                    }
                });
            }
        }
    });
    effect({
        let runtime = Rc::clone(&runtime);
        move || {
            if active.get() {
                let runtime = Rc::clone(&runtime);
                let refresh = store.refresh_id();
                let request_revision = reminder_revision.with(|revision| *revision);
                let follow_revision = store.follow_revision();
                crate::wiring::tasks::spawn_in_app(async move {
                    let follows = runtime.list_sports_follows();
                    let saved = runtime.list_sports_reminders();
                    let preferences = runtime.sports_browse_preferences().await.ok();
                    if ui.is_live() && refresh == store.refresh_id() {
                        store.restore_organization(preferences, false);
                    }
                    if let Ok(follows) = follows.await
                        && ui.is_live()
                    {
                        store.restore_follows(follow_revision, follows);
                    }
                    if let Ok(saved) = saved.await
                        && ui.is_live()
                        && !editing_reminder.with(|busy| *busy)
                        && reminder_revision.with(|revision| *revision == request_revision)
                    {
                        reminders.set(saved);
                    }
                });
            }
        }
    });
    let fixture_scope = RefCell::new((false, Vec::new()));
    let startup_fixtures_started = stored(false);
    effect(move || {
        let is_active = active.get();
        let needs_snapshot = live_banner.get() || is_active;
        let fixture_enabled = store.fixtures().enabled;
        if let Some(token) = cancel.borrow_mut().take() {
            token.cancel();
        }
        if needs_snapshot {
            let _ = (
                query_bucket.get(),
                crate::root::shared::data_version(ui),
                store.refresh_id(),
            );
        }
        let now = sports_now();
        // Keep the request envelope shared with reminder revalidation. The store
        // applies each league's display and next-game horizons within it.
        let Some((today, window)) = crate::kit::clock::sports_windows(now, Schedule::overview())
        else {
            return;
        };
        let browse_fixtures = fixture_visible.get();
        let warm_startup = !browse_fixtures && !startup_fixtures_started.with(|started| *started);
        let windows = if fixture_enabled && foreground.get() && (browse_fixtures || warm_startup) {
            let saved = follows.get();
            if browse_fixtures {
                let group = fixture_group.get();
                let score = score_league.get();
                let scope = match &group {
                    Some(GroupKey::League(league)) => FixtureScope::League(league),
                    _ => FixtureScope::Overview {
                        score_league: score.as_ref(),
                        follows: &saved,
                    },
                };
                runtime.sports_fixture_windows_for(
                    window,
                    FixtureScope::WithVideo {
                        browse: &scope,
                        leagues: &video_leagues.get(),
                    },
                )
            } else {
                runtime.sports_fixture_windows_for(window, FixtureScope::Startup(&saved))
            }
        } else {
            Vec::new()
        };
        let warm_saved_fixtures = warm_startup && !windows.is_empty();
        if warm_saved_fixtures {
            startup_fixtures_started.replace(true);
        }
        let scope_changed = {
            let (was_browsing, previous_windows) = &*fixture_scope.borrow();
            *was_browsing != browse_fixtures || *previous_windows != windows
        };
        if scope_changed {
            // New fixture scopes must not queue behind the old requests,
            // including when opening a hub while its startup request is pending.
            runtime.set_sports_fixtures_visible(false);
            runtime.set_sports_fixtures_visible(!windows.is_empty());
            fixture_scope.replace((browse_fixtures, windows.clone()));
        }
        if !needs_snapshot && windows.is_empty() {
            untracked(|| store.querying(FixtureRequests::default(), false));
            return;
        }
        let token = CancelToken::new();
        *cancel.borrow_mut() = Some(token.clone());
        #[cfg(feature = "test-support")]
        let request_refresh = untracked(|| store.refresh_id());
        let follow_revision = store.follow_revision();
        let mut requests = FixtureRequests {
            pending: windows
                .iter()
                .map(|window| window.league().clone())
                .collect(),
            ..Default::default()
        };
        untracked(|| {
            store.set_time(now, today, window);
            store.querying(requests.clone(), true);
        });
        let runtime = Rc::clone(&runtime);
        // Returning to Sports may have ended the previous handoff while its
        // observations were still fresh. Restore grace for this cycle before
        // a tune can race the guide read.
        runtime.preserve_sports_fixture_handoff(&windows, now);
        crate::wiring::tasks::spawn_in_app(async move {
            let control = || InspectionControl {
                cancel: token.clone(),
                ..InspectionControl::default()
            };
            let publish = |result: iptv_runtime::inspection::InspectionResult<SportsSnapshot>,
                           requests: &FixtureRequests| {
                if token.is_canceled() || !ui.is_live() {
                    return;
                }
                ui.run(|| {
                    batch(|| {
                        match result {
                            Ok(mut snapshot) => {
                                if snapshot.guide_read_failed()
                                    || follow_revision != store.follow_revision()
                                {
                                    snapshot.follows = store.snapshot().follows.clone();
                                }
                                if warm_saved_fixtures
                                    || (is_active && reminders.with(|prefs| !prefs.is_empty()))
                                {
                                    runtime.schedule_sports_reminders(&snapshot, now);
                                }
                                publish_snapshot(
                                    store,
                                    index,
                                    &runtime,
                                    snapshot,
                                    window,
                                    now,
                                    watch_enabled,
                                );
                            }
                            Err(_) => {
                                index.set(None);
                                store.publish(None);
                            }
                        }
                        store.querying(
                            requests.clone(),
                            !requests.pending.is_empty() && store.exploring(),
                        );
                        if is_active {
                            refresh_search();
                        }
                    });
                    #[cfg(feature = "test-support")]
                    crate::test_support::playback::record_sports_hub_landed(request_refresh);
                });
            };

            // Publish local and cached discovery first. The request below is
            // optional, and cache policy handles coalescing and freshness.
            runtime.restore_sports_fixtures(&windows, now).await;
            if token.is_canceled() || !ui.is_live() {
                return;
            }
            publish(
                runtime.query_sports(window, now, control()).await,
                &requests,
            );
            if token.is_canceled() || !ui.is_live() {
                return;
            }
            let mut refreshes = stream::iter(windows)
                .map(|fixture_window| {
                    let league = fixture_window.league().clone();
                    let refresh = runtime.refresh_sports_fixtures(fixture_window, now);
                    async move { (league, refresh.await) }
                })
                .buffer_unordered(2)
                .take_until(token.canceled());
            while let Some((league, result)) = refreshes.next().await {
                if token.is_canceled() || !ui.is_live() {
                    break;
                }
                requests.pending.remove(&league);
                if result.is_err_and(|error| error != FixtureError::Canceled) {
                    requests.failed.insert(league);
                }
                publish(
                    runtime.query_sports(window, now, control()).await,
                    &requests,
                );
            }
        });
    });
    Some(store)
}

fn publish_snapshot(
    store: SportsStore,
    index: Signal<Option<Rc<SportsSnapshot>>>,
    runtime: &iptv_runtime::Runtime,
    snapshot: SportsSnapshot,
    window: Interval,
    now: i64,
    watch_enabled: bool,
) {
    let mut replay_until = std::collections::BTreeMap::new();
    let options = snapshot
        .options
        .iter()
        .map(|choice| {
            let in_schedule = watch_enabled && runtime.sports_option_in_current_schedule(choice);
            let replay = if in_schedule {
                runtime.sports_replay_until(choice, now)
            } else {
                None
            };
            if let Some(until) = replay {
                replay_until
                    .entry(choice.option.event.clone())
                    .or_insert_with(Vec::new)
                    .push((choice.option.channel.clone(), choice.option.airing, until));
            }
            Choice {
                option: choice.option.clone(),
                source: choice.source_name().to_owned(),
                in_schedule,
                start_over: replay.is_some(),
                plays: snapshot.channel_plays(&choice.option.channel),
                number: runtime
                    .sports_option_current_row(choice)
                    .map(|row| runtime.schedule().channel_number(row)),
                listing: choice.listing_title().map(str::to_owned),
            }
        })
        .collect();
    store.publish(Some(Snapshot {
        events: snapshot.events.clone(),
        programme_teams: Default::default(),
        links: snapshot.links.clone(),
        options,
        guide: snapshot.coverage,
        complete_fixture_windows: snapshot.complete_fixture_windows().clone(),
        fixture_leagues: runtime
            .sports_fixture_windows(window)
            .into_iter()
            .map(|window| window.league().clone())
            .collect(),
        fixture_status: snapshot.fixture_coverage,
        reminder_events: snapshot
            .reminder_event_keys()
            .into_iter()
            .cloned()
            .collect(),
        official_reminder_times: snapshot
            .events
            .iter()
            .filter_map(|event| match snapshot.reminder_time(event) {
                Some(ReminderTime::Kickoff(time)) => Some((event.key.clone(), time)),
                _ => None,
            })
            .collect(),
        fixture_events: snapshot.fixture_event_keys().clone(),
        fresh_fixture_events: snapshot.fresh_fixture_event_keys().clone(),
        fixture_completions: snapshot
            .events
            .iter()
            .filter_map(|event| Some((event.key.clone(), snapshot.fixture_completion(&event.key)?)))
            .collect(),
        replay_until,
        cup_airings: snapshot
            .follows
            .teams
            .iter()
            .filter_map(|team| {
                let airings = snapshot.guide_cup_airings(team);
                (!airings.is_empty()).then(|| (team.clone(), airings.to_vec()))
            })
            .collect(),
        suppressed_fixtures: snapshot.suppressed_fixtures().to_vec(),
        feed_rules: snapshot.feed_rules.clone(),
        detected_channels: snapshot.detected_team_channels(),
        team_feeds: snapshot.team_feeds.clone(),
        broadcast_networks: snapshot
            .events
            .iter()
            .filter_map(|event| {
                let names = snapshot
                    .broadcast_networks(&event.key)
                    .iter()
                    .filter(|name| !iptv_presentation::sports::looks_scored(name))
                    .map(String::as_str)
                    .collect::<Vec<_>>();
                (!names.is_empty()).then(|| (event.key.clone(), names.join(" · ")))
            })
            .collect(),
        fixture_labels: snapshot
            .events
            .iter()
            .filter_map(|event| {
                snapshot
                    .fixture_event_label(&event.key)
                    .map(|label| (event.key.clone(), label.to_owned()))
            })
            .collect(),
        venue_roles: snapshot
            .events
            .iter()
            .filter_map(|event| {
                let roles = snapshot.venue_roles(&event.key).try_into().ok()?;
                Some((event.key.clone(), roles))
            })
            .collect(),
        follows: snapshot.follows.clone(),
        directory: store.snapshot().directory.clone(),
    }));
    index.set(Some(Rc::new(snapshot)));
}

enum ReminderOutcome {
    Added(Reminder, LeagueKey, ReminderTime),
    Canceled(Vec<iptv_core::sports::reminders::ReminderKey>),
}

fn apply_reminder_edit(
    ui: Owner,
    reminders: Signal<Vec<Reminder>>,
    permission: reminder_permission::Permission,
    saved: Result<ReminderOutcome, iptv_runtime::Error>,
) {
    use crate::wiring::runtime_events::sports_reminders::{close, refresh};

    match saved {
        Ok(ReminderOutcome::Added(reminder, league, time)) => {
            let key = reminder.key.clone();
            let lead = reminder.lead_seconds;
            reminders.update(|prefs| {
                prefs.retain(|pref| pref.key != reminder.key);
                prefs.push(reminder);
            });
            if !crate::wiring::runtime_events::sports_reminders::saved_in_app(&league, time, lead) {
                permission.saved(ui, reminders, key, league, time);
            }
            refresh(ui);
        }
        Ok(ReminderOutcome::Canceled(keys)) => {
            for key in &keys {
                close(key);
            }
            reminders.update(|prefs| prefs.retain(|pref| !keys.contains(&pref.key)));
            refresh(ui);
        }
        Err(error) => {
            use crate::kit::i18n::tr;
            let message = if error.sports_reminder_limit() {
                tr("You have 128 active Sports reminders. Remove one to add another.")
            } else {
                tr("Could not save Sports reminder")
            };
            crate::kit::toast::notify(message);
        }
    }
}

/// The published choice behind `option`, with its evidence, for
/// admission (`sports_tune`). None once a newer snapshot dropped it.
pub(crate) fn choice_for(ui: Owner, option: &WatchOption) -> Option<SportsOption> {
    let SearchIndex(index) = ui.run(use_context::<SearchIndex>)?;
    untracked(|| find_choice(index, option))
}

/// Watches a panel's channel row full screen at once, through the one
/// path a game takes (`sports_watch`): a verified airing goes through the
/// Sports admission; a channel that may be showing the game tunes like any
/// Live TV channel, PIN and all, and the "Is this…?" card asks about it.
fn watch_now(
    ui: Owner,
    owner: Stored<Option<SportsStore>>,
    index: Signal<Option<Rc<SportsSnapshot>>>,
    watch_enabled: bool,
    option: WatchOption,
    action: PlaybackIntent,
) {
    use crate::root::sports_watch::{From, watch, watch_possible};
    if !watch_enabled {
        return;
    }
    let Some(choice) = find_choice(index, &option) else {
        // A viewer's answer to a guide listing doesn't create guide proof.
        if action == PlaybackIntent::Live
            && option.airing.contains(now_unix())
            && untracked(|| {
                crate::root::sports_watch::is_confirmed(ui, &option.event, &option.channel)
            })
        {
            let runtime = crate::wiring::runtime_owner::runtime();
            if let Some(row) = runtime.sports_guide_channel(&option, &*runtime.schedule()) {
                crate::root::sports_watch::watch_guide_listing(ui, option, row, None);
            }
        }
        return;
    };
    // By the fixture, not the channel's listing, which may already have
    // started.
    let now = now_unix();
    let (event, kickoff) = index.with(|index| {
        index
            .as_ref()
            .and_then(|index| index.events.iter().find(|event| event.key == option.event))
            .map_or((EventStatus::Unknown, None), |event| {
                (event.status, event.interval.map(Interval::start))
            })
    });
    let press = channel_row::press(
        action == PlaybackIntent::Live,
        option.status,
        option.confirms_live(&option.event, now),
        event,
        kickoff,
        now,
    );
    match press {
        Press::BeforeKickoff | Press::ChannelOnly => {
            // The channel now, as any channel plays (PIN and all). The game
            // is not on it, so it is not watched as one.
            let runtime = crate::wiring::runtime_owner::runtime();
            if let Some(row) = runtime.sports_option_current_row(&choice) {
                crate::root::sports_watch::leave_pending(
                    ui,
                    crate::root::sports_watch::Next::HandOffThenTune(row),
                );
            }
        }
        Press::Game => {
            let key = option.event.clone();
            watch(
                ui,
                choice,
                match action {
                    PlaybackIntent::Live => SportsPlaybackAction::WatchLive,
                    PlaybackIntent::StartOver => SportsPlaybackAction::StartOver,
                },
                From::Panel,
                move || {
                    if let Some(Some(store)) = owner.try_with(|value| *value) {
                        store.show_details(key, true);
                        store.reload();
                    }
                },
            );
        }
        Press::Possible => {
            watch_possible(ui, option, From::Panel);
        }
    }
}

/// Opens a game's panel over whatever is showing, video included. Returns
/// `false` when Sports is off or the game is no longer listed.
///
/// The full-screen Sports controls call this for the playing game.
pub(crate) fn open_game_panel(ui: Owner, event: &EventKey) -> bool {
    let Some(store) = store(ui) else {
        return false;
    };
    if store.event(event).is_none() {
        return false;
    }
    crate::root::menu::open_sports(
        ui,
        iptv_presentation::sports::Panel::Game {
            event: event.clone(),
            team: None,
            channel_page: 0,
        },
        true,
    )
}

fn find_choice(
    index: Signal<Option<Rc<SportsSnapshot>>>,
    option: &WatchOption,
) -> Option<SportsOption> {
    index.with(|index| {
        index
            .as_ref()?
            .options
            .iter()
            .find(|choice| &choice.option == option)
            .cloned()
    })
}

fn now_unix() -> i64 {
    let schedule = crate::wiring::runtime_owner::schedule();
    if schedule.follows_wall_clock() {
        crate::kit::clock::wall_unix()
    } else {
        iptv_core::guide::unix_of(&*schedule, crate::kit::clock::now_minute_in(&*schedule))
    }
}

#[cfg(test)]
mod watch_now_tests;

#[cfg(test)]
pub(super) fn provide_test_hub(store: SportsStore) {
    provide_context(SportsPreference {
        enabled: signal(true),
        watch_enabled: true,
    });
    provide_context(store);
}

#[cfg(test)]
mod one_game_tests {
    use super::*;
    use iptv_core::sports::EventKey;
    use iptv_core::sports::identity::EventLinks;
    use iptv_core::sports::reminders::ReminderKey;

    fn reminder(key: &str, event: &str) -> Reminder {
        Reminder {
            key: ReminderKey(key.into()),
            event: EventKey(event.into()),
            lead_seconds: 120,
            revision: 1,
        }
    }

    /// Cancelling one reminder on a merged game cancels every reminder on it,
    /// whichever listing it was saved on, and none on another game. Pure table
    /// (no clock, wait or shared state: docs/test-stability.md categories
    /// 1-11 do not apply).
    #[test]
    fn cancelling_a_reminder_takes_every_reminder_on_the_same_game() {
        let prefs = [
            reminder("pref-other", "game-other"),
            reminder("pref-alias", "game-alias"),
            reminder("pref-canonical", "game-canonical"),
        ];
        let links = EventLinks::default().with_projection(
            [(
                EventKey("game-alias".into()),
                EventKey("game-canonical".into()),
            )]
            .into(),
        );
        let both = Some(vec![
            ReminderKey("pref-alias".into()),
            ReminderKey("pref-canonical".into()),
        ]);
        for asked in ["pref-alias", "pref-canonical"] {
            assert_eq!(
                reminders_on_one_game(&links, &prefs, &ReminderKey(asked.into())),
                both,
                "asked as {asked}"
            );
        }
        assert_eq!(
            reminders_on_one_game(&links, &prefs, &ReminderKey("pref-other".into())),
            Some(vec![ReminderKey("pref-other".into())])
        );
        assert_eq!(
            reminders_on_one_game(&links, &prefs, &ReminderKey("pref-missing".into())),
            None
        );
    }
}
