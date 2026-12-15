//! Foreground delivery of durable Sports reminder preferences: a native
//! notification before kickoff, and once the game has started on a channel
//! that carries it, an in-app notice whose Watch plays it.

use std::{cell::RefCell, rc::Rc};

use iptv_core::sports::{
    Event, Interval, LeagueKey,
    leagues::{ReminderNotice, ReminderPolicy, Schedule},
    reminders::{Alarm, Delivery, ReminderKey},
};
use iptv_import::CancelToken;
use iptv_runtime::{
    inspection::InspectionControl,
    sports::{Kickoff, ReminderTime},
};
use nsh_core::{notifications::Notification, platform::Lifecycle, prelude::*};

const PREFIX: &str = "patina-sports-";

#[derive(Clone)]
struct Refresh(Rc<RefCell<Option<CancelToken>>>);

#[derive(Clone, Copy)]
struct Notice(Stored<Option<(ReminderKey, crate::kit::toast::Dismissal)>>);

impl Notice {
    fn dismiss(self, key: Option<&ReminderKey>) {
        let removed = self
            .0
            .with(|shown| shown.take_if(|(owner, _)| key.is_none_or(|key| owner == key)));
        if let Some((_, dismissal)) = removed {
            dismissal.dismiss();
        }
    }
}

fn window(now: i64) -> Option<Interval> {
    crate::kit::clock::sports_windows(now, Schedule::overview()).map(|(_, window)| window)
}

/// Hooks the owning window's lifecycle, guide publication and notification taps.
pub(crate) fn bind(ui: Owner) {
    let owner = crate::wiring::runtime_owner::runtime();
    if owner.sports_reminder_delivery() == Delivery::Unavailable {
        return;
    }
    let slot: Rc<RefCell<Option<CancelToken>>> = Rc::default();
    provide_context(Refresh(Rc::clone(&slot)));
    let notice = Notice(stored(None));
    provide_context(notice);
    let retired = Rc::clone(&owner);
    let cleanup_slot = Rc::clone(&slot);
    cleanup(move || {
        if let Some(cancel) = cleanup_slot.borrow_mut().take() {
            cancel.cancel();
        }
        retired.quiesce_sports_reminders();
    });
    effect(move || {
        let _ = crate::root::shared::data_version(ui);
        let visible = lifecycle() != Lifecycle::Background;
        let ready = crate::root::shared::library_catalog_shown(ui);
        if visible && ready && crate::host::sports_enabled(&owner.settings()) {
            refresh(ui);
        } else {
            if let Some(cancel) = slot.borrow_mut().take() {
                cancel.cancel();
            }
            owner.quiesce_sports_reminders();
            notice.dismiss(None);
        }
    });
    crate::wiring::tasks::spawn_in_app(async move {
        loop {
            let id = next_notification_press().await;
            if !ui.is_live() || id.is_empty() {
                return;
            }
            if let Some(key) = reminder_key(&id) {
                open_saved(ui, key).await;
            }
        }
    });
}

/// Reconciles the current schedule after a saved reminder edit or guide refresh.
pub(crate) fn refresh(ui: Owner) {
    let Some(Refresh(slot)) = ui.run(use_context::<Refresh>) else {
        return;
    };
    let owner = crate::wiring::runtime_owner::runtime();
    if !crate::host::sports_enabled(&owner.settings()) {
        if let Some(cancel) = slot.borrow_mut().take() {
            cancel.cancel();
        }
        owner.quiesce_sports_reminders();
        if let Some(notice) = ui.run(use_context::<Notice>) {
            notice.dismiss(None);
        }
        return;
    }
    if ui.run(lifecycle) == Lifecycle::Background {
        return;
    }
    let now = crate::kit::clock::wall_unix();
    let Some(window) = window(now) else {
        return;
    };
    let control = InspectionControl::default();
    let cancel = control.cancel.clone();
    if let Some(previous) = slot.borrow_mut().replace(cancel.clone()) {
        previous.cancel();
    }
    crate::wiring::tasks::spawn_in_app(async move {
        let Ok(preferences) = owner.list_sports_reminders().await else {
            return;
        };
        if preferences.is_empty() || cancel.is_canceled() || !ui.is_live() {
            return;
        }
        let Ok(snapshot) = owner.query_sports(window, now, control).await else {
            return;
        };
        if !cancel.is_canceled()
            && ui.is_live()
            && crate::host::sports_enabled(&owner.settings())
            && ui.run(lifecycle) != Lifecycle::Background
        {
            owner.schedule_sports_reminders(&snapshot, now);
        }
    });
}

fn notification_id(key: &ReminderKey) -> String {
    format!("{PREFIX}{}", key.0)
}

fn reminder_key(id: &str) -> Option<ReminderKey> {
    let key = id.strip_prefix(PREFIX)?;
    (key.len() == 32 && key.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .then(|| ReminderKey(key.to_owned()))
}

/// Closes the canceled preference's native and in-app notices.
pub(crate) fn close(key: &ReminderKey) {
    close_notification(notification_id(key));
    if let Some(notice) = use_context::<Notice>() {
        notice.dismiss(Some(key));
    }
}

pub(super) fn unscheduled(ui: Owner, reminders: Vec<iptv_core::sports::reminders::Reminder>) {
    if let Some(store) = crate::root::sports::store(ui) {
        for reminder in reminders {
            ui.run(|| close(&reminder.key));
            store.reminder_unscheduled(reminder);
        }
    }
}

fn game_title(event: &Event) -> String {
    let title = iptv_presentation::sports::event_title(event);
    if title.is_empty() {
        crate::kit::i18n::tr("Sports").to_owned()
    } else {
        title
    }
}

/// Shows the confirmation for a reminder delivered within the app.
pub(crate) fn saved_in_app(league: &LeagueKey, time: ReminderTime, lead: u32) -> bool {
    if ReminderPolicy::for_league(&league.0).advance_notice != ReminderNotice::PassiveToast {
        return false;
    }
    let now = crate::kit::clock::wall_unix();
    let status = crate::kit::reminder_words::saved(time, league, lead, now, true);
    let limit = crate::kit::i18n::tr("The message appears if Patina is open then.");
    crate::kit::toast::notify(&format!("{status} · {limit}"));
    true
}

fn foreground(ui: Owner) -> bool {
    ui.is_live()
        && crate::host::sports_enabled(&crate::wiring::runtime_owner::runtime().settings())
        && ui.run(lifecycle) != Lifecycle::Background
}

/// Shows the verified Watch notice synchronously with the runtime's final delivery check.
pub(super) fn kickoff(
    ui: Owner,
    Kickoff {
        key,
        event,
        roles,
        time,
        choice,
    }: Kickoff,
) {
    // The wall clock can be corrected while the runtime's timer is waiting.
    let now = crate::kit::clock::wall_unix();
    if !foreground(ui)
        || !event.interval.is_some_and(|game| game.contains(now))
        || !choice.option.confirms_live(&event.key, now)
    {
        return;
    }
    ui.run(|| {
        let Some(Notice(notice)) = use_context::<Notice>() else {
            return;
        };
        let title = game_title(&event);
        // Masked as the game panel shows it while scores are hidden.
        let channel = crate::root::sports_watch::channel_name(ui, &choice.option);
        let start = crate::kit::sports_words::StartWording::for_league(&event.league);
        let text = match time {
            ReminderTime::Kickoff(_) => start.watch_notice(&title, &channel),
            ReminderTime::Airing(_) => crate::kit::i18n::trf(
                "{game} is airing on {channel}",
                &[
                    ("game", title.as_str().into()),
                    ("channel", channel.as_str().into()),
                ],
            ),
        };
        let shown = crate::kit::toast::notify_sports_watch(&text, move || {
            if foreground(ui) {
                crate::root::sports_watch::kickoff(ui, choice, event, roles);
            }
        });
        notice.with(|notice| *notice = shown.map(|dismissal| (key, dismissal)));
    });
}

/// Delivers the claimed advance notification with only the matchup and kickoff.
pub(super) fn due(ui: Owner, alarm: Alarm) {
    if !foreground(ui) {
        return;
    }
    let owner = crate::wiring::runtime_owner::runtime();
    let now = crate::kit::clock::wall_unix();
    let Some(window) = window(now) else {
        return;
    };
    crate::wiring::tasks::spawn_in_app(async move {
        let Ok(Some(notice)) = owner
            .resolve_sports_reminder_notice(
                alarm.clone(),
                window,
                now,
                InspectionControl::default(),
            )
            .await
        else {
            return;
        };
        #[cfg(feature = "test-support")]
        owner
            .wait_boundary_hold("sports_reminder", "resolved")
            .await;
        deliver_advance(ui, &owner, &alarm.key, notice).await;
        #[cfg(feature = "test-support")]
        owner
            .wait_boundary_hold("sports_reminder", "finished")
            .await;
    });
}

async fn deliver_advance(
    ui: Owner,
    owner: &iptv_runtime::Runtime,
    key: &ReminderKey,
    notice: iptv_runtime::sports::ReminderNotice,
) {
    // Resolution and the host reply can each outlast the verified interval.
    let end = notice.time.interval().end();
    let now = crate::kit::clock::wall_unix();
    if !foreground(ui) || now >= end {
        return;
    }
    let title = crate::kit::reminder_words::matchup(&notice.event, &notice.roles);
    let kickoff = crate::kit::reminder_words::start(notice.time, &notice.event.league, now);
    if ReminderPolicy::for_league(&notice.event.league.0).advance_notice
        == ReminderNotice::PassiveToast
    {
        ui.run(|| crate::kit::toast::notify(&format!("{title} · {kickoff}")));
        return;
    }
    let id = notification_id(key);
    let notification = Notification::new(&id, &title, &kickoff);
    let shown = show_notification(notification).await;
    if !crate::host::sports_enabled(&owner.settings()) {
        close_notification(id);
    } else if !shown && ui.is_live() && crate::kit::clock::wall_unix() < end {
        ui.run(|| crate::kit::toast::notify_on(0, &format!("{title} · {kickoff}")));
    }
}

async fn open_saved(ui: Owner, key: ReminderKey) {
    let owner = crate::wiring::runtime_owner::runtime();
    if !crate::host::sports_enabled(&owner.settings()) {
        return;
    }
    let now = crate::kit::clock::wall_unix();
    let Some(window) = window(now) else {
        return;
    };
    let Ok(preferences) = owner.list_sports_reminders().await else {
        return;
    };
    let Some(saved) = preferences.into_iter().find(|item| item.key == key) else {
        return;
    };
    let Ok(snapshot) = owner
        .query_sports(window, now, InspectionControl::default())
        .await
    else {
        return;
    };
    // An earlier notification can be opened after its kickoff was corrected.
    // The non-reused reminder key identifies the saved fixture, not a channel.
    let current_key = snapshot
        .links
        .projected(&saved.event)
        .unwrap_or(&saved.event);
    let available = snapshot.reminder_event_keys().contains(current_key)
        && snapshot.events.iter().any(|event| {
            &event.key == current_key && event.status != iptv_core::sports::EventStatus::Canceled
        });
    if available
        && ui.is_live()
        && owner.list_sports_reminders().await.is_ok_and(|current| {
            current
                .iter()
                .any(|item| item.key == key && item.event == saved.event)
        })
        && ui.is_live()
        && crate::host::sports_enabled(&owner.settings())
    {
        ui.run(|| crate::root::sports::open_reminder(ui, snapshot, &saved.event));
    }
}
