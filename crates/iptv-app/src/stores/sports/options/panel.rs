//! Panels for games, empty schedule rows, and team and group options, as rows of
//! the shared context menu (`stores/menu.rs`, `shell/menu_view.rs`).

use std::hash::{DefaultHasher, Hash, Hasher};

use iptv_core::sports::leagues::{GameNoun, ReminderNotice, ReminderPolicy, matchup_for};
use iptv_presentation::menu::{Heading, Row, SportsItem};
use iptv_presentation::sports::{Absence, AbsenceReason};
use nsh_core::{notifications::NotificationPermission, platform::Os};

use super::*;
use crate::kit::i18n::{tr, trf};
use crate::kit::reminder_words;
use crate::kit::sports_words::{
    StartWording, empty_fixture_window, finished_label, game_details, label_with_lock, league_name,
    loading_fixtures, look_for_game, panel_state_for_league, score_safe_channel, sport_title,
    watch_label,
};
use iptv_presentation::sports::{
    MatchupLabels, PanelLine, PanelOutcome, PanelRows, PanelTag, looks_scored,
};

use iptv_runtime::sports::TeamFeed;

const CHANNEL_LIMIT: usize = 3;

fn channel_offset(page: usize, count: usize) -> usize {
    page.min(count.saturating_sub(1) / CHANNEL_LIMIT) * CHANNEL_LIMIT
}

/// A stable number for a row's channel, team or league.
fn id(value: &impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

fn channel_id(option: &WatchOption) -> u64 {
    id(&(
        &option.event,
        option.channel.source,
        &option.channel.incarnation,
        &option.channel.channel,
        option.airing.start(),
        option.airing.end(),
    ))
}

fn follow_id(follow: &SportsFollow) -> u64 {
    id(&panel_follow(follow.clone()))
}

fn to_follow(follow: &Follow) -> SportsFollow {
    match follow {
        Follow::Team(team) => SportsFollow::Team(team.clone()),
        Follow::League(league) => SportsFollow::League(league.clone()),
    }
}

/// Builds a panel's rows with the text each one shows.
#[derive(Default)]
struct Rows {
    rows: Vec<(Row, PanelLine)>,
    info: u16,
}

impl Rows {
    fn info(&mut self, line: PanelLine) {
        self.rows.push((Row::Info(self.info), line));
        self.info += 1;
    }

    fn note(&mut self, text: &str) {
        self.info(PanelLine {
            title: text.to_owned(),
            wraps: true,
            ..PanelLine::default()
        });
    }

    fn heading(&mut self, heading: Heading) {
        self.rows
            .push((Row::Heading(heading), PanelLine::default()));
    }

    fn action(&mut self, item: SportsItem, line: PanelLine) {
        self.rows.push((
            Row::Action {
                item: iptv_presentation::menu::MenuItem::Sports(item),
                enabled: true,
            },
            line,
        ));
    }

    fn titled(&mut self, item: SportsItem, title: String) {
        self.action(
            item,
            PanelLine {
                title,
                ..PanelLine::default()
            },
        );
    }
}

impl SportsStore {
    pub(crate) fn clear_score_reveals(self) {
        self.revealed.set(BTreeSet::new());
    }

    /// The rows of a Sports panel, or none once its subject is gone.
    pub(crate) fn panel_rows(self, panel: &Panel) -> Option<PanelRows> {
        match panel {
            Panel::TeamChannels(league) => self.team_channel_rows(league),
            Panel::PreferredChannel { team, page } => self.feed_rows(team, *page),
            Panel::Game {
                event,
                team,
                channel_page,
            } => self.game_rows(event, team.as_ref(), *channel_page),
            Panel::CandidatesExhausted(event) => self.exhausted_rows(event),
            Panel::ChannelAnswer { event, channel } => self.answer_rows(event, *channel),
            Panel::Absence(absence) => self.absence_rows(absence),
            Panel::Unfollow(follow) => Some(self.unfollow_rows(follow)),
            Panel::Group(_) | Panel::Team { .. } | Panel::Hidden => self.option_rows(panel),
        }
    }

    /// Acts on a Sports panel's row.
    pub(crate) fn panel_choose(self, panel: &Panel, item: SportsItem) -> PanelOutcome {
        match panel {
            Panel::TeamChannels(_) | Panel::PreferredChannel { .. } => {
                self.choose_feed(panel, item)
            }
            Panel::Game {
                event,
                team,
                channel_page,
            } => self.game_choose(event, team.as_ref(), *channel_page, item),
            Panel::CandidatesExhausted(event) => {
                if item == SportsItem::Guide {
                    self.details_action(DetailsAction::Guide(event.clone()));
                }
                PanelOutcome::Close
            }
            Panel::ChannelAnswer { event, channel } => {
                if item == SportsItem::ForgetAnswer
                    && let Some(choice) = self.answered_choice(event, *channel)
                {
                    let forget = self.hooks.with(|hooks| Rc::clone(&hooks.forget_answer));
                    forget(&choice.option);
                }
                PanelOutcome::Back
            }
            Panel::Absence(absence) => self.absence_choose(absence, item),
            Panel::Unfollow(follow) => match item {
                SportsItem::RemoveFavorite => {
                    self.follow(to_follow(follow), FollowState::Unfollowed);
                    PanelOutcome::Back
                }
                _ => PanelOutcome::Back,
            },
            Panel::Group(_) | Panel::Team { .. } | Panel::Hidden => {
                let Some(action) = self
                    .option_actions(panel)
                    .into_iter()
                    .find(|action| option_item(action) == item)
                else {
                    return PanelOutcome::Stay;
                };
                match self.apply_option(panel, action.clone()) {
                    Some(next) => PanelOutcome::Open(next),
                    None if matches!(action, OptionAction::Favorite(..)) => PanelOutcome::Stay,
                    None => PanelOutcome::Close,
                }
            }
        }
    }

    fn game_rows(
        self,
        key: &EventKey,
        team: Option<&TeamKey>,
        channel_page: usize,
    ) -> Option<PanelRows> {
        // The failed game stays on screen with its notice when a rebuild of the
        // hub no longer lists it.
        let event = self
            .event(key)
            .or_else(|| self.failed_event.get().filter(|failed| &failed.key == key))?;
        let key = &event.key;
        let now = self.now();
        let scores = self.scores_for(key);
        let mut rows = Rows::default();
        if self.failed_game.get().as_ref() == Some(key) {
            rows.note(tr("This airing changed or is unavailable"));
        }

        let mut actions = self.details_actions(key, team);
        let finished = event.status == EventStatus::Final;
        let channels = self.playing_channels(&event);
        let upcoming = is_upcoming(&event, now);
        let profile = matchup_for(&event.league.0);
        let candidates = self.candidate_count(key);
        let guesses = if profile.show_guide_candidate_count {
            candidates
        } else {
            0
        };
        let only_guesses = candidates > 0 && channels.iter().all(|choice| !self.trusted(choice));
        let first_candidate = only_guesses
            && !finished
            && channels
                .first()
                .is_some_and(|choice| self.playable_candidate(choice));
        let first = channel_offset(channel_page, channels.len());
        actions.retain(|action| {
            if matches!(action, DetailsAction::Reminder(_)) {
                self.push_action(&mut rows, &event, action);
                false
            } else {
                true
            }
        });
        rows.heading(Heading::WhereToWatch);
        if matches!(event.status, EventStatus::Scheduled | EventStatus::Live) {
            self.snapshot.with(|snapshot| {
                if let Some(names) = snapshot.broadcast_networks.get(key) {
                    rows.note(&trf(
                        "Broadcast on {networks}",
                        &[("networks", names.as_str().into())],
                    ));
                }
            });
        }
        if only_guesses && guesses > 0 && !finished {
            rows.heading(Heading::NotSure);
        }
        let initial = if finished {
            if channels.is_empty() {
                rows.note(tr("No replay kept"));
            }
            channels
                .first()
                .map(|choice| SportsItem::FromKickoff(channel_id(&choice.option)))
        } else if channels.is_empty()
            || (only_guesses && !first_candidate && profile.prefer_guide_for_candidates)
        {
            if channels.is_empty() {
                rows.note(tr(match GameNoun::for_league(&event.league.0) {
                    GameNoun::Game => {
                        "None of your channels lists this game. Your provider may not carry it."
                    }
                    GameNoun::Match => {
                        "None of your channels lists this match. Your provider may not carry it."
                    }
                }));
            }
            self.push_guide(&mut rows, &event);
            Some(SportsItem::Guide)
        } else if first_candidate {
            channels.get(first).map(|choice| self.channel_item(choice))
        } else {
            None
        };
        for (position, choice) in channels.iter().enumerate().skip(first).take(CHANNEL_LIMIT) {
            if finished {
                let repeated = channels.iter().any(|other| {
                    other.option.channel == choice.option.channel
                        && other.option.airing != choice.option.airing
                });
                let line = self.archive_line(&event, choice, position == 0, repeated);
                rows.action(SportsItem::FromKickoff(channel_id(&choice.option)), line);
                continue;
            }
            let mut line = self.channel_line(choice, &event, upcoming);
            match self.channel_item(choice) {
                item @ SportsItem::Switch(_) => {
                    // An off-playlist channel can lack a guide number. Keep
                    // its destination identifiable when its title is masked.
                    if scores == Scores::Hidden
                        && choice.number.is_none()
                        && looks_scored(&choice.option.name)
                        && !choice.source.trim().is_empty()
                        && !looks_scored(&choice.source)
                    {
                        line.subtitle = choice.source.clone();
                    }
                    line.title = trf(
                        "Switch playlist for {channel}",
                        &[("channel", line.title.as_str().into())],
                    );
                    rows.action(item, line);
                }
                item @ SportsItem::ChannelInfo(_) => {
                    line.hint = Some(tr("Back to close").to_owned());
                    rows.action(item, line);
                }
                item => rows.action(item, line),
            }
        }
        let remaining = channels.len().saturating_sub(first + CHANNEL_LIMIT);
        if remaining > 0 {
            rows.titled(
                SportsItem::ShowMoreChannels,
                trf(
                    "{count, plural, one {Show # more channel} other {Show # more channels}}",
                    &[("count", remaining.into())],
                ),
            );
        }
        if first > 0 {
            rows.titled(
                SportsItem::PreviousChannels,
                tr("Previous channels").to_owned(),
            );
        }
        if first_candidate {
            self.push_guide(&mut rows, &event);
        }
        actions.retain(|action| match action {
            DetailsAction::Watch(_) | DetailsAction::Switch(_) | DetailsAction::Guide(_) => false,
            DetailsAction::FromKickoff(_) if finished => false,
            DetailsAction::Multiview(_) | DetailsAction::Record(_) if finished => false,
            DetailsAction::FromKickoff(option) => {
                let wording = StartWording::for_replay(Some(&event), option.airing, now);
                let title = if channels
                    .first()
                    .is_some_and(|choice| choice.option.channel == option.channel)
                {
                    wording.replay().to_owned()
                } else {
                    wording.replay_on(&self.channel_label(option))
                };
                rows.action(
                    details_item(action).unwrap(),
                    PanelLine {
                        title: label_with_lock(option, title),
                        hint: Some(tr("OK to watch full screen").to_owned()),
                        ..PanelLine::default()
                    },
                );
                false
            }
            _ => true,
        });
        if !actions.is_empty() {
            rows.heading(Heading::More);
        }
        for action in actions {
            self.push_action(&mut rows, &event, &action);
        }
        let score = if finished && profile.show_named_final_score {
            self.revealed_final_score(&event, scores)
        } else {
            scores
                .for_event(&event)
                .map(|[first, second]| format!("{first}–{second}"))
        };
        let state = panel_state_for_league(&event, now);
        let state = if guesses > 0 && !finished {
            format!(
                "{state} · {}",
                crate::kit::sports_words::candidate_status(guesses)
            )
        } else {
            state
        };
        Some(PanelRows {
            kicker: league_name(&event.league).to_owned(),
            title: self.display_title(&event),
            matchup: self.snapshot.with(|snapshot| {
                let roles = snapshot
                    .venue_roles
                    .get(&event.key)
                    .map_or(&[][..], |roles| roles.as_slice());
                MatchupLabels::new(event.matchup(roles))
            }),
            state: Some(state),
            score,
            initial: initial.filter(|_| !upcoming || self.hub_hint(&event) != HubHint::Reminder),
            rows: rows.rows,
        })
    }

    fn push_guide(self, rows: &mut Rows, event: &Event) {
        rows.action(
            SportsItem::Guide,
            PanelLine {
                title: look_for_game(event, self.now()),
                wraps: true,
                ..PanelLine::default()
            },
        );
    }

    fn exhausted_rows(self, key: &EventKey) -> Option<PanelRows> {
        let event = self.event(key)?;
        let mut rows = Rows::default();
        rows.note(&trf(
            match GameNoun::for_league(&event.league.0) {
                GameNoun::Game => {
                    "None of the channels showing {league} is showing this game. \
                    Your provider may not carry it."
                }
                GameNoun::Match => {
                    "None of the channels showing {league} is showing this match. \
                    Your provider may not carry it."
                }
            },
            &[("league", league_name(&event.league).into())],
        ));
        self.push_guide(&mut rows, &event);
        rows.titled(SportsItem::LiveGames, tr("Live games").to_owned());
        Some(PanelRows {
            kicker: league_name(&event.league).to_owned(),
            title: self.display_title(&event),
            initial: Some(SportsItem::Guide),
            rows: rows.rows,
            ..PanelRows::default()
        })
    }

    fn trusted(self, choice: &Choice) -> bool {
        channel_row::trusted(choice.option.status, || {
            self.hooks.with(|hooks| (hooks.confirmed)(&choice.option))
        })
    }

    fn playing_channels(self, event: &Event) -> Vec<Choice> {
        if event.status == EventStatus::Final {
            // Live rows are channels. Finished rows are individual broadcasts:
            // another showing on the same channel may expire independently.
            let mut channels = self.choices(&event.key, ChoiceOrder::PANEL);
            let now = self.now();
            let mut seen = BTreeSet::new();
            channels.retain(|choice| {
                choice.in_schedule
                    && choice.start_over
                    && self
                        .replay_until(&choice.option)
                        .is_none_or(|until| until >= now)
                    && seen.insert(channel_id(&choice.option))
            });
            if channels.iter().any(|choice| self.trusted(choice)) {
                channels.retain(|choice| self.trusted(choice));
            }
            return channels;
        }
        let mut channels = self.channel_rows(&event.key);
        if channels.iter().all(|choice| !self.trusted(choice)) {
            channels.sort_by_key(|choice| !self.playable_candidate(choice));
        }
        channels
    }

    fn playable_candidate(self, choice: &Choice) -> bool {
        sports::candidate(
            &choice.option,
            choice.in_schedule,
            choice.start_over,
            self.now(),
            sports::Try::Now,
        )
    }

    /// How many current guide channels can be tried when the game has no verified channel.
    fn candidate_count(self, key: &EventKey) -> usize {
        let mut choices = self.choices(key, ChoiceOrder::SNAPSHOT);
        choices.retain(|choice| self.choice_available(choice));
        if choices.iter().any(|choice| self.trusted(choice)) {
            return 0;
        }
        let now = self.now();
        choices
            .iter()
            .filter(|choice| {
                sports::candidate(
                    &choice.option,
                    choice.in_schedule,
                    choice.start_over,
                    now,
                    sports::Try::Either,
                )
            })
            .map(|choice| {
                let channel = &choice.option.channel;
                (channel.source, &channel.incarnation, &channel.channel)
            })
            .collect::<BTreeSet<_>>()
            .len()
    }

    fn revealed_final_score(self, event: &Event, scores: Scores) -> Option<String> {
        if scores == Scores::Hidden {
            return None;
        }
        let snapshot = self.snapshot();
        let matchup = event.matchup(
            snapshot
                .venue_roles
                .get(&event.key)
                .map_or(&[], |roles| roles.as_slice()),
        );
        match (matchup.teams(), matchup.scores()) {
            ([home, away], Some([first, second])) => {
                Some(format!("{} {first} – {second} {}", home.name, away.name))
            }
            _ => Some(tr("Score not available").to_owned()),
        }
    }

    fn archive_line(
        self,
        event: &Event,
        choice: &Choice,
        primary: bool,
        repeated: bool,
    ) -> PanelLine {
        let wording = StartWording::for_replay(Some(event), choice.option.airing, self.now());
        let name = self.channel_label(&choice.option);
        let time = if repeated {
            club_datetime(choice.option.airing.start())
        } else {
            crate::kit::clock::time_only(choice.option.airing.start())
        };
        let trusted = self.trusted(choice);
        let title = if (primary || repeated) && trusted {
            wording.replay().to_owned()
        } else {
            wording.replay_on(&name)
        };
        PanelLine {
            title: label_with_lock(&choice.option, title),
            subtitle: if (primary || repeated) && trusted {
                format!("{name} · {time}")
            } else {
                time
            },
            well: choice.number.map(|number| number.to_string()),
            tag: Some(self.channel_tag(choice)),
            hint: Some(tr("OK to watch full screen").to_owned()),
            ..PanelLine::default()
        }
    }

    fn channel_rows(self, key: &EventKey) -> Vec<Choice> {
        let mut positions = BTreeMap::new();
        let mut channels: Vec<Choice> = Vec::new();
        for choice in self.choices(key, ChoiceOrder::PANEL) {
            let channel = &choice.option.channel;
            let identity = (
                channel.source,
                channel.incarnation.clone(),
                channel.channel.clone(),
            );
            match positions.entry(identity) {
                std::collections::btree_map::Entry::Vacant(entry) => {
                    entry.insert(channels.len());
                    channels.push(choice);
                }
                std::collections::btree_map::Entry::Occupied(entry) => {
                    let previous = &mut channels[*entry.get()];
                    if self.watchable(&choice)
                        && !self.watchable(previous)
                        && (choice.option.status == previous.option.status
                            || self.hooks.with(|hooks| (hooks.confirmed)(&choice.option)))
                    {
                        *previous = choice;
                    }
                }
            }
        }
        channels
    }

    fn channel_item(self, choice: &Choice) -> SportsItem {
        let channel = channel_id(&choice.option);
        match self.offer(choice) {
            channel_row::Offer::Watch => SportsItem::Watch(channel),
            channel_row::Offer::Switch => SportsItem::Switch(channel),
            channel_row::Offer::Info => SportsItem::ChannelInfo(channel),
        }
    }

    fn answered_choice(self, key: &EventKey, channel: u64) -> Option<Choice> {
        self.choices(key, ChoiceOrder::PANEL)
            .into_iter()
            .find(|choice| {
                channel_id(&choice.option) == channel
                    && self.hooks.with(|hooks| (hooks.confirmed)(&choice.option))
            })
    }

    fn answer_rows(self, key: &EventKey, channel: u64) -> Option<PanelRows> {
        let choice = self.answered_choice(key, channel)?;
        let mut rows = Rows::default();
        rows.titled(SportsItem::ForgetAnswer, tr("Forget my answer").to_owned());
        Some(PanelRows {
            title: self.channel_label(&choice.option),
            rows: rows.rows,
            ..PanelRows::default()
        })
    }

    fn channel_tag(self, choice: &Choice) -> PanelTag {
        if self.hooks.with(|hooks| (hooks.confirmed)(&choice.option)) {
            PanelTag::Confirmed
        } else if choice.option.status == WatchStatus::Confirmed {
            PanelTag::Verified
        } else {
            PanelTag::NotVerified
        }
    }

    fn channel_line(self, choice: &Choice, event: &Event, upcoming: bool) -> PanelLine {
        let tag = self.channel_tag(choice);
        let hidden = self.scores_for(&choice.option.event) == Scores::Hidden;
        let channel = self.channel_label(&choice.option);
        let title = label_with_lock(&choice.option, channel.clone());
        let unlocked = channel == title;
        let subtitle = choice
            .listing
            .as_ref()
            .filter(|listing| {
                unlocked
                    && tag == PanelTag::NotVerified
                    && (!hidden || !self.snapshot().programme_teams.hides(listing))
            })
            .map_or_else(String::new, |listing| {
                if !iptv_core::sports::leagues::matchup_for(&event.league.0)
                    .show_guide_listing_start
                {
                    trf(
                        "Guide says “{title}”",
                        &[("title", listing.as_str().into())],
                    )
                } else {
                    let time = crate::kit::clock::time_only(choice.option.airing.start());
                    trf(
                        "Guide says “{title}”, from {time}",
                        &[
                            ("title", listing.as_str().into()),
                            ("time", time.as_str().into()),
                        ],
                    )
                }
            });
        PanelLine {
            title,
            subtitle,
            well: choice.number.map(|number| number.to_string()),
            tag: Some(tag),
            hint: Some(
                if upcoming {
                    tr("OK to watch this channel now")
                } else {
                    tr("OK to watch full screen")
                }
                .to_owned(),
            ),
            wraps: false,
        }
    }

    fn push_action(self, rows: &mut Rows, event: &Event, action: &DetailsAction) {
        let Some(item) = details_item(action) else {
            return;
        };
        let channel = |option: &WatchOption| self.channel_label(option);
        let start = StartWording::for_league(&event.league);
        let passive = ReminderPolicy::for_league(&event.league.0).advance_notice
            == ReminderNotice::PassiveToast;
        let line = match action {
            DetailsAction::Reminder(ReminderEdit::Add(_, _, time)) => PanelLine {
                title: match time {
                    ReminderTime::Kickoff(_) => start.remind_me(REMINDER_LEAD_MINUTES),
                    ReminderTime::Airing(_) => trf(
                        "Remind me {count} minutes before the airing",
                        &[("count", REMINDER_LEAD_MINUTES.into())],
                    ),
                },
                subtitle: if passive {
                    tr("Shows while Patina is open").to_owned()
                } else {
                    String::new()
                },
                wraps: true,
                ..PanelLine::default()
            },
            DetailsAction::Reminder(ReminderEdit::Cancel(_)) if passive => {
                if let Some(label) = self.reminder_status(event) {
                    rows.titled(SportsItem::KeepReminder, label);
                }
                PanelLine {
                    title: tr("Cancel reminder").to_owned(),
                    ..PanelLine::default()
                }
            }
            DetailsAction::Reminder(ReminderEdit::Cancel(key)) => {
                let permission = self.hooks.with(|hooks| (hooks.reminder_permission)());
                let text = match permission {
                    Some(NotificationPermission::Granted) => self.hooks.with(|hooks| {
                        let lead = (hooks.reminders)()
                            .into_iter()
                            .find(|reminder| &reminder.key == key)?
                            .lead_seconds;
                        let time = self.snapshot().reminder_time(event)?;
                        Some(reminder_words::saved(
                            time,
                            &event.league,
                            lead,
                            self.now(),
                            false,
                        ))
                    }),
                    Some(_) => Some(tr("Reminder saved").to_owned()),
                    None => None,
                };
                if let Some(text) = text {
                    rows.note(&text);
                    if permission == Some(NotificationPermission::Granted) {
                        rows.note(tr("Reminders appear while Patina is open"));
                    }
                }
                if matches!(
                    permission,
                    Some(NotificationPermission::Default | NotificationPermission::Denied)
                ) {
                    rows.action(
                        SportsItem::EnableReminderNotifications,
                        PanelLine {
                            title: tr("Enable notifications").to_owned(),
                            subtitle: tr(if os() == Os::Android {
                                "Android notifications are off"
                            } else {
                                "Notifications are off"
                            })
                            .to_owned(),
                            wraps: true,
                            ..PanelLine::default()
                        },
                    );
                }
                PanelLine {
                    title: tr("Cancel reminder").to_owned(),
                    ..PanelLine::default()
                }
            }
            DetailsAction::Multiview(option) => PanelLine {
                title: trf(
                    "Add {channel} live to multiview",
                    &[("channel", channel(option).as_str().into())],
                ),
                ..PanelLine::default()
            },
            DetailsAction::Record(_) => PanelLine {
                title: tr("Record now").to_owned(),
                ..PanelLine::default()
            },
            DetailsAction::Follow(_, state) => PanelLine {
                title: match state {
                    FollowState::Following => tr("Add to Favorites"),
                    FollowState::Unfollowed => tr("Remove from Favorites"),
                }
                .to_owned(),
                ..PanelLine::default()
            },
            DetailsAction::TeamOptions(_) => PanelLine {
                title: tr("Team options").to_owned(),
                ..PanelLine::default()
            },
            DetailsAction::Score(_) => PanelLine {
                title: if self.scores_for(&event.key) == Scores::Visible {
                    tr("Hide the score")
                } else {
                    tr("Show the score")
                }
                .to_owned(),
                subtitle: tr(match GameNoun::for_league(&event.league.0) {
                    GameNoun::Game => "Only this game",
                    GameNoun::Match => "Only this match",
                })
                .to_owned(),
                ..PanelLine::default()
            },
            DetailsAction::AddPlaylist => PanelLine {
                title: tr("Add a playlist").to_owned(),
                ..PanelLine::default()
            },
            DetailsAction::Watch(_)
            | DetailsAction::Switch(_)
            | DetailsAction::FromKickoff(_)
            | DetailsAction::Guide(_) => return,
        };
        rows.action(item, line);
    }

    fn favorite_label(self, target: &SportsFollow, state: FollowState) -> String {
        let name = match target {
            SportsFollow::League(league) => league_name(league).to_owned(),
            SportsFollow::Team(team) => self.team_name(team),
        };
        let args = &[("name", name.as_str().into())];
        match state {
            FollowState::Following => trf("Add {name} to Favorites", args),
            FollowState::Unfollowed => trf("Remove {name} from Favorites", args),
        }
    }

    fn game_choose(
        self,
        key: &EventKey,
        team: Option<&TeamKey>,
        channel_page: usize,
        item: SportsItem,
    ) -> PanelOutcome {
        if matches!(
            item,
            SportsItem::ShowMoreChannels | SportsItem::PreviousChannels
        ) {
            let Some(event) = self.event(key) else {
                return PanelOutcome::Stay;
            };
            let channels = self.playing_channels(&event);
            let page = channel_offset(channel_page, channels.len()) / CHANNEL_LIMIT;
            let new_page = if item == SportsItem::ShowMoreChannels {
                page + 1
            } else {
                page.saturating_sub(1)
            };
            let first = channels.get(new_page * CHANNEL_LIMIT).map(|choice| {
                if event.status == EventStatus::Final {
                    SportsItem::FromKickoff(channel_id(&choice.option))
                } else {
                    self.channel_item(choice)
                }
            });
            return PanelOutcome::ChangeChannelPage(
                Panel::Game {
                    event: key.clone(),
                    team: team.cloned(),
                    channel_page: new_page,
                },
                first,
            );
        }
        if let Some(event) = self.event(key) {
            if item == SportsItem::Guide {
                if event.status == EventStatus::Final {
                    return PanelOutcome::Stay;
                }
                self.details_action(DetailsAction::Guide(event.key));
                return PanelOutcome::Close;
            }
            if event.status == EventStatus::Final
                && let SportsItem::FromKickoff(channel) = item
            {
                if let Some(choice) = self
                    .playing_channels(&event)
                    .into_iter()
                    .find(|choice| channel_id(&choice.option) == channel)
                {
                    self.watch(choice.option, PlaybackIntent::StartOver);
                    return PanelOutcome::Close;
                }
                return PanelOutcome::Stay;
            }
        }
        if item == SportsItem::EnableReminderNotifications {
            self.hooks
                .with(|hooks| (hooks.enable_reminder_notifications)());
            return PanelOutcome::Stay;
        }
        let Some(action) = self
            .details_actions(key, team)
            .into_iter()
            .find(|action| details_item(action) == Some(item))
        else {
            return PanelOutcome::Stay;
        };
        match action {
            DetailsAction::Follow(follow, FollowState::Unfollowed) => {
                PanelOutcome::Open(Panel::Unfollow(panel_follow(follow)))
            }
            DetailsAction::TeamOptions(team) => PanelOutcome::Open(Panel::Team {
                team,
                game: Some(key.clone()),
            }),
            action @ (DetailsAction::Follow(..)
            | DetailsAction::Score(_)
            | DetailsAction::Reminder(_)) => {
                self.details_action(action);
                PanelOutcome::Stay
            }
            action => {
                self.details_action(action);
                PanelOutcome::Close
            }
        }
    }

    fn absence_rows(self, absence: &Absence) -> Option<PanelRows> {
        if !self.absence_is_current(absence) || self.fixture_row_failed(absence) {
            return None;
        }
        let team = &absence.team.key;
        let name = absence.team.name.clone();
        let mut rows = Rows::default();
        let next = self.next_game(absence);
        let (status, next_text) = self.absence_words(absence, next.as_ref());
        if !status.is_empty() {
            rows.note(&status);
        }
        if next.is_none() && Schedule::for_league(&absence.league.0).next_fixture_for_idle_club {
            rows.note(tr("Patina looks two weeks ahead."));
        }
        if let (Some(event), Some(title)) = (next, next_text) {
            let channel = self
                .choices(&event.key, ChoiceOrder::PANEL)
                .into_iter()
                .find(|choice| choice.option.status == WatchStatus::Confirmed)
                .map_or_else(String::new, |choice| self.channel_label(&choice.option));
            rows.info(PanelLine {
                title,
                subtitle: channel,
                wraps: true,
                ..PanelLine::default()
            });
            for action in self.details_actions(&event.key, Some(team)) {
                if matches!(action, DetailsAction::Reminder(_)) {
                    self.push_action(&mut rows, &event, &action);
                }
            }
        }
        rows.heading(Heading::More);
        let follow = SportsFollow::Team(team.clone());
        let state = toggle_follow(self.snapshot().follows.teams.contains(team));
        rows.action(
            SportsItem::Favorite(follow_id(&follow)),
            PanelLine {
                title: self.favorite_label(&follow, state),
                wraps: true,
                ..PanelLine::default()
            },
        );
        rows.action(
            SportsItem::TeamOptions(id(team)),
            PanelLine {
                title: trf("More options for {name}", &[("name", name.as_str().into())]),
                wraps: true,
                ..PanelLine::default()
            },
        );
        Some(PanelRows {
            kicker: league_name(&absence.league).to_owned(),
            title: name,
            rows: rows.rows,
            ..PanelRows::default()
        })
    }

    fn absence_choose(self, absence: &Absence, item: SportsItem) -> PanelOutcome {
        if !self.absence_is_current(absence) || self.fixture_row_failed(absence) {
            return PanelOutcome::Close;
        }
        let team = &absence.team.key;
        match item {
            SportsItem::Remind
            | SportsItem::CancelReminder
            | SportsItem::EnableReminderNotifications => {
                if let Some(event) = self.next_game(absence) {
                    if let Some(action) = self
                        .details_actions(&event.key, Some(team))
                        .into_iter()
                        .find(|action| {
                            details_item(action) == Some(item)
                                && matches!(action, DetailsAction::Reminder(_))
                        })
                    {
                        self.details_action(action);
                        return if ReminderPolicy::for_league(&absence.league.0)
                            .close_club_panel_on_edit
                        {
                            PanelOutcome::Close
                        } else {
                            PanelOutcome::Stay
                        };
                    }
                    if item == SportsItem::EnableReminderNotifications {
                        return self.game_choose(&event.key, Some(team), 0, item);
                    }
                }
                PanelOutcome::Stay
            }
            SportsItem::KeepReminder => PanelOutcome::Stay,
            SportsItem::Favorite(_) => {
                if self.snapshot().follows.teams.contains(team) {
                    PanelOutcome::Open(Panel::Unfollow(Follow::Team(team.clone())))
                } else {
                    self.follow(SportsFollow::Team(team.clone()), FollowState::Following);
                    PanelOutcome::Stay
                }
            }
            SportsItem::TeamOptions(_) => PanelOutcome::Open(Panel::Team {
                team: team.clone(),
                game: None,
            }),
            _ => PanelOutcome::Stay,
        }
    }

    fn unfollow_rows(self, follow: &Follow) -> PanelRows {
        let name = match follow {
            Follow::Team(team) => self.team_name(team),
            Follow::League(league) => league_name(league).to_owned(),
        };
        let mut rows = Rows::default();
        rows.note(tr(
            "The hub order and reminders change for everyone who uses this TV.",
        ));
        rows.titled(
            SportsItem::KeepFavorite,
            trf("Keep {name}", &[("name", name.as_str().into())]),
        );
        rows.titled(SportsItem::RemoveFavorite, tr("Remove").to_owned());
        PanelRows {
            kicker: String::new(),
            title: trf(
                "Remove {name} from Favorites?",
                &[("name", name.as_str().into())],
            ),
            rows: rows.rows,
            ..PanelRows::default()
        }
    }

    fn option_rows(self, panel: &Panel) -> Option<PanelRows> {
        let actions = self.option_actions(panel);
        if actions.is_empty() && !matches!(panel, Panel::Hidden) {
            return None;
        }
        let title = match panel {
            Panel::Group(group) => crate::kit::sports_words::group_label(group),
            Panel::Team { team, .. } => self.team_name(team),
            _ => tr("Manage hidden items").to_owned(),
        };
        let mut rows = Rows::default();
        for action in &actions {
            let title = match action {
                OptionAction::Favorite(follow, state) => self.favorite_label(follow, *state),
                OptionAction::Hide => match panel {
                    Panel::Team { .. } => tr("Hide team"),
                    _ => tr("Hide group"),
                }
                .to_owned(),
                OptionAction::Earlier => tr("Move up").to_owned(),
                OptionAction::Later => tr("Move down").to_owned(),
                OptionAction::TeamChannels => tr("Team channels").to_owned(),
                OptionAction::PreferredChannel(_) => tr("Preferred channel").to_owned(),
                OptionAction::ManageHidden => tr("Manage hidden items").to_owned(),
                OptionAction::ShowLeague(league) => {
                    trf("Show {name}", &[("name", league_name(league).into())])
                }
                OptionAction::ShowTeam(team) => trf(
                    "Show {name}",
                    &[("name", self.team_name(team).as_str().into())],
                ),
                OptionAction::GameDetails(key) => {
                    let event = self.event(key);
                    game_details(event.as_ref().map(|event| &event.league)).to_owned()
                }
            };
            rows.titled(option_item(action), title);
        }
        Some(PanelRows {
            kicker: String::new(),
            title,
            rows: rows.rows,
            ..PanelRows::default()
        })
    }

    pub(crate) fn reminder_unscheduled(self, reminder: Reminder) {
        self.unscheduled_reminders.update(|removed| {
            removed.insert(reminder.key, reminder.event);
        });
    }

    /// What to draw on a saved club's empty schedule row.
    pub(crate) fn absence_text(self, absence: &Absence) -> ClubRowText {
        let next = self.next_game(absence);
        let (status, next) = self.absence_words(absence, next.as_ref());
        let title = match &next {
            Some(next) if !status.is_empty() => format!("{status} · {next}"),
            Some(next) => next.clone(),
            None => status.clone(),
        };
        ClubRowText {
            title,
            status,
            next,
            reminder: self.club_reminder_text(absence),
            cup: self.club_cup_line(absence),
        }
    }

    /// Channel evidence for a row, or the channel to show in the hub header.
    pub(crate) fn channel_facts(self, key: &EventKey, order: ChoiceOrder) -> ChannelFacts {
        let event = self.event(key);
        if let Some(event) = event
            .as_ref()
            .filter(|event| event.status == EventStatus::Final)
            && (order == ChoiceOrder::PANEL || self.retained_final(&event.key))
        {
            return self.finished_channel_facts(event, order);
        }
        let playing = (order == ChoiceOrder::PANEL)
            .then(|| {
                let playing = self.hooks.with(|hooks| Rc::clone(&hooks.playing));
                self.choices(key, ChoiceOrder::SNAPSHOT)
                    .into_iter()
                    .find(|choice| {
                        self.choice_available(choice) && playing(&choice.option).is_some()
                    })
            })
            .flatten();
        let viewer_channel = playing.or_else(|| {
            self.playing_channels(event.as_ref()?)
                .into_iter()
                .find(|choice| self.channel_tag(choice) == PanelTag::Confirmed)
        });
        let use_viewer_channel = viewer_channel.is_some();
        let live = event.as_ref().is_some_and(|event| {
            iptv_presentation::sports::live_now(event.status, event.interval, self.now())
        });
        let now = self.now();
        let first = viewer_channel
            .or_else(|| {
                if order == ChoiceOrder::SNAPSHOT {
                    return None;
                }
                self.preferred_live_choice(key)
                    .filter(|choice| self.offers_watch_question(choice))
                    .or_else(|| {
                        self.channel_rows(key)
                            .into_iter()
                            .find(|choice| !live || choice.option.airing.contains(now))
                    })
            })
            .map(|choice| {
                let name = label_with_lock(&choice.option, self.channel_label(&choice.option));
                let status = if self.channel_tag(&choice) == PanelTag::Confirmed {
                    tr("Confirmed by you")
                } else {
                    watch_label(choice.option.status)
                };
                (name, status)
            });
        let show_candidates = !use_viewer_channel
            && event
                .as_ref()
                .is_some_and(|event| matchup_for(&event.league.0).show_guide_candidate_count);
        ChannelFacts {
            candidates: if show_candidates {
                self.candidate_count(key)
            } else {
                0
            },
            notice: event
                .as_ref()
                .filter(|_| !use_viewer_channel)
                .and_then(|event| self.channel_notice(event)),
            first,
            finished: None,
            replay_retention: None,
        }
    }

    fn finished_channel_facts(self, event: &Event, order: ChoiceOrder) -> ChannelFacts {
        // Keep the summary on the same replay the panel focuses.
        let replay = self.playing_channels(event).into_iter().next();
        let first = replay.as_ref().and_then(|choice| {
            let status = match (order, self.channel_tag(choice)) {
                (_, PanelTag::Confirmed) => tr("Confirmed by you"),
                (ChoiceOrder::PANEL, PanelTag::Verified) => tr("Verified"),
                (ChoiceOrder::PANEL, PanelTag::NotVerified) => tr("Not verified"),
                _ => return None,
            };
            Some((self.channel_label(&choice.option), status))
        });
        let replay_retention = replay.as_ref().map_or_else(
            || Some(tr("No replay kept").to_owned()),
            |choice| self.finished_replay_text(choice),
        );
        let finished = replay_retention
            .as_ref()
            .filter(|_| order == ChoiceOrder::SNAPSHOT)
            .map(|replay| format!("{} · {replay}", finished_label(Some(&event.league))));
        ChannelFacts {
            candidates: 0,
            notice: None,
            first,
            finished,
            replay_retention,
        }
    }

    /// The covered-window status and the next fixture, when known.
    fn absence_words(self, absence: &Absence, next: Option<&Event>) -> (String, Option<String>) {
        let noun = GameNoun::for_league(&absence.league.0);
        if self.fixture_row_failed(absence) {
            return (
                crate::kit::sports_words::fixtures_failed(noun).to_owned(),
                None,
            );
        }
        if self.fixture_row_loading(absence) {
            return (loading_fixtures(noun).to_owned(), None);
        }
        let next = next.map(|event| self.next_game_text(absence, event));
        let schedule = Schedule::for_league(&absence.league.0);
        if !schedule.next_fixture_for_idle_club {
            return (absence_status(absence.reason, noun).to_owned(), next);
        }
        if next.is_none() {
            if self.club_fixture_postponed(absence) {
                return (
                    crate::kit::sports_words::postponed_pending().to_owned(),
                    None,
                );
            }
            let certified = self.club_look_ahead(schedule).is_some_and(|horizon| {
                self.snapshot
                    .with(|snapshot| snapshot.evidence().covers(&absence.league, horizon))
            });
            if !certified {
                return (
                    tr("Fixture coverage is incomplete or out of date").to_owned(),
                    None,
                );
            }
            if self.cup_airing(absence).is_none() {
                return (
                    tr(match noun {
                        GameNoun::Game => "No game in the next two weeks",
                        GameNoun::Match => "No match in the next two weeks",
                    })
                    .to_owned(),
                    None,
                );
            }
        }
        let status = if self.certified_club_week(absence) {
            tr(match noun {
                GameNoun::Game => "No league game this week",
                GameNoun::Match => "No league match this week",
            })
        } else {
            ""
        };
        (status.to_owned(), next)
    }

    fn reminder_status(self, event: &Event) -> Option<String> {
        let reminder = self.reminder_for(&event.key)?;
        let time = self.snapshot().reminder_time(event)?;
        let when = club_datetime(
            time.interval()
                .start()
                .saturating_sub(i64::from(reminder.lead_seconds)),
        );
        Some(trf(
            "Reminder set · {when}",
            &[("when", when.as_str().into())],
        ))
    }

    fn club_reminder_text(self, absence: &Absence) -> Option<String> {
        let snapshot = self.snapshot();
        if let Some(status) = self
            .next_game(absence)
            .and_then(|event| self.reminder_status(&event))
        {
            return Some(status);
        }
        self.unscheduled_reminders.with(|removed| {
            snapshot
                .events
                .iter()
                .any(|event| {
                    event.league == absence.league
                        && removed
                            .values()
                            .any(|key| snapshot.canonical(key) == &event.key)
                        && event
                            .participants
                            .iter()
                            .any(|team| schedule_team_key(&event.league, team) == absence.team.key)
                })
                .then(|| tr("Reminder cancelled · Time to be announced").to_owned())
        })
    }

    fn finished_replay_text(self, choice: &Choice) -> Option<String> {
        let when = club_datetime(self.replay_until(&choice.option)?);
        Some(trf(
            "Replay until {when}",
            &[("when", when.as_str().into())],
        ))
    }

    pub(crate) fn play_cup(self, absence: &Absence) {
        if self.absence_is_current(absence)
            && let Some(cup) = self.cup_airing(absence)
            && cup.airing.contains(self.now())
        {
            let group = self.focus.get_untracked().group;
            let events = self.group_events(&group);
            let absences = self.absences(&group);
            if let Some(row) = self
                .rows(&events, &absences)
                .into_iter()
                .find(|row| row.absence == Some(absence))
            {
                self.focus.update(|focus| focus.select_row(&row));
                self.panel.set(Pane::ClubGuide);
                let watch = self.hooks.with(|hooks| Rc::clone(&hooks.watch_cup));
                watch(cup);
            }
        }
    }

    /// These channels have no game-specific reveal. A feed names no game, so
    /// any replay in the preview hides its name, which can carry a score.
    fn feed_label(self, name: &str) -> String {
        if feed_names_shown(&self.hub_facts()) {
            name.to_owned()
        } else {
            score_safe_channel(name, || None)
        }
    }

    fn club_cup_line(self, absence: &Absence) -> Option<(String, bool)> {
        let cup = self.cup_airing(absence)?;
        let title = cup
            .title
            .split_once(':')
            .filter(|(prefix, _)| prefix.eq_ignore_ascii_case(cup.competition))
            .map_or(cup.title.as_str(), |(_, title)| title.trim());
        let time = crate::kit::clock::time_only(cup.airing.start());
        let channel = self.feed_label(&cup.channel_name);
        let label = trf(
            "From the guide: {competition} · {title} · {channel}, {time} · Not verified",
            &[
                ("competition", cup.competition.into()),
                ("title", title.into()),
                ("channel", channel.as_str().into()),
                ("time", time.as_str().into()),
            ],
        );
        Some((label, cup.airing.contains(self.now())))
    }

    fn club_fixture_postponed(self, absence: &Absence) -> bool {
        let now = self.now();
        self.snapshot.with(|snapshot| {
            snapshot.guide_events().any(|event| {
                event.league == absence.league
                    && event.status == EventStatus::Postponed
                    && snapshot.fresh_fixture_events.contains(&event.key)
                    && event.interval.is_none_or(|game| game.end() > now)
                    && event
                        .participants
                        .iter()
                        .any(|team| schedule_team_key(&event.league, team) == absence.team.key)
            })
        })
    }

    fn club_look_ahead(self, schedule: Schedule) -> Option<Interval> {
        let now = self.now();
        let (_, request) = crate::kit::clock::sports_windows(now, schedule)?;
        Interval::new(now, request.end())
    }

    fn next_game(self, absence: &Absence) -> Option<Event> {
        let now = self.now();
        let schedule = Schedule::for_league(&absence.league.0);
        let end = self
            .club_look_ahead(schedule)?
            .end()
            .min(self.window.get().end());
        let first = if schedule.next_fixture_for_idle_club {
            now
        } else {
            absence.interval.end().max(now)
        };
        self.snapshot.with(|snapshot| {
            snapshot
                .guide_events()
                .filter(|event| {
                    event.league == absence.league
                        && (!schedule.next_fixture_for_idle_club
                            || snapshot.fresh_fixture_events.contains(&event.key))
                        && channel_row::still_to_be_played(event.status)
                        && snapshot
                            .reminder_time(event)
                            .is_some_and(|time| (first..end).contains(&time.interval().start()))
                        && event.participants.iter().any(|entry| {
                            schedule_team_key(&event.league, entry) == absence.team.key
                        })
                })
                .min_by_key(|event| {
                    snapshot
                        .reminder_time(event)
                        .map(|time| time.interval().start())
                })
                .cloned()
        })
    }

    /// A compact opponent and time line for an idle team.
    fn next_game_text(self, absence: &Absence, event: &Event) -> String {
        let opponent = event
            .participants
            .iter()
            .find(|entry| schedule_team_key(&event.league, entry) != absence.team.key)
            .map_or_else(|| sport_title(event), |entry| entry.name.clone());
        let Some(time) = self.snapshot().reminder_time(event) else {
            return tr("Time to be announced").to_owned();
        };
        let start = time.interval().start();
        if Schedule::for_league(&absence.league.0).next_fixture_for_idle_club {
            let when = club_datetime(start);
            let venue = self.snapshot.with(|snapshot| {
                let roles = snapshot.venue_roles.get(&event.key);
                event
                    .participants
                    .iter()
                    .enumerate()
                    .find_map(|(index, team)| {
                        (schedule_team_key(&event.league, team) == absence.team.key)
                            .then(|| roles.and_then(|roles| roles.get(index).copied()))
                            .flatten()
                    })
                    .unwrap_or(VenueRole::Unspecified)
            });
            return trf(
                match (GameNoun::for_league(&event.league.0), venue) {
                    (GameNoun::Game, VenueRole::Home) => "Next game {when} · at home to {team}",
                    (GameNoun::Game, VenueRole::Away) => "Next game {when} · away at {team}",
                    (GameNoun::Game, _) => "Next game {when} vs {team}",
                    (GameNoun::Match, VenueRole::Home) => "Next match {when} · at home to {team}",
                    (GameNoun::Match, VenueRole::Away) => "Next match {when} · away at {team}",
                    (GameNoun::Match, _) => "Next match {when} vs {team}",
                },
                &[
                    ("when", when.as_str().into()),
                    ("team", opponent.as_str().into()),
                ],
            );
        }
        let time = crate::kit::clock::time_only(start);
        if absence.reason == AbsenceReason::NoGameTonight {
            use iptv_presentation::clock::{day_at, weekday_at};
            let offset = crate::kit::clock::offset_minutes(start);
            let day = weekday_at(day_at(start, offset), crate::kit::i18n::clock_style());
            return trf(
                "Next: {day} {time} vs {team}",
                &[
                    ("day", day.into()),
                    ("time", time.as_str().into()),
                    ("team", opponent.as_str().into()),
                ],
            );
        }
        let when = format!(
            "{}, {}",
            crate::kit::clock::date_only(start),
            time.replace(' ', "\u{a0}"),
        );
        trf(
            "Next: {team} · {when}",
            &[
                ("team", opponent.as_str().into()),
                ("when", when.as_str().into()),
            ],
        )
    }
}

fn club_datetime(start: i64) -> String {
    format!(
        "{}, {}",
        crate::kit::clock::date_only(start),
        crate::kit::clock::time_only(start)
    )
}

fn absence_status(reason: AbsenceReason, noun: GameNoun) -> &'static str {
    match reason {
        AbsenceReason::CertifiedBye => tr("Bye week"),
        AbsenceReason::NoGameTonight => tr("No game tonight"),
        AbsenceReason::NoGame => empty_fixture_window(noun),
    }
}

fn details_item(action: &DetailsAction) -> Option<SportsItem> {
    Some(match action {
        DetailsAction::Watch(option) => SportsItem::Watch(channel_id(option)),
        DetailsAction::FromKickoff(option) => SportsItem::FromKickoff(channel_id(option)),
        DetailsAction::Switch(option) => SportsItem::Switch(channel_id(option)),
        DetailsAction::Multiview(option) => SportsItem::Multiview(channel_id(option)),
        DetailsAction::Record(option) => SportsItem::Record(channel_id(option)),
        DetailsAction::Follow(follow, _) => SportsItem::Favorite(follow_id(follow)),
        DetailsAction::TeamOptions(team) => SportsItem::TeamOptions(id(team)),
        DetailsAction::Reminder(ReminderEdit::Add(..)) => SportsItem::Remind,
        DetailsAction::Reminder(ReminderEdit::Cancel(_)) => SportsItem::CancelReminder,
        DetailsAction::Score(_) => SportsItem::Score,
        DetailsAction::Guide(_) => SportsItem::Guide,
        DetailsAction::AddPlaylist => SportsItem::AddPlaylist,
    })
}

fn option_item(action: &OptionAction) -> SportsItem {
    match action {
        OptionAction::Favorite(follow, _) => SportsItem::Favorite(follow_id(follow)),
        OptionAction::Hide => SportsItem::Hide,
        OptionAction::Earlier => SportsItem::Earlier,
        OptionAction::Later => SportsItem::Later,
        OptionAction::TeamChannels => SportsItem::TeamChannels,
        OptionAction::PreferredChannel(team) => SportsItem::PreferredChannel(id(team)),
        OptionAction::ManageHidden => SportsItem::ManageHidden,
        OptionAction::ShowLeague(league) => SportsItem::Show(id(league)),
        OptionAction::ShowTeam(team) => SportsItem::Show(id(team)),
        OptionAction::GameDetails(_) => SportsItem::GameDetails,
    }
}

// Team feed preferences change ranking only. The runtime owns airing evidence.
const FEED_PAGE: usize = 12;

fn suggestions(
    store: SportsStore,
    snapshot: &Snapshot,
    league: &LeagueKey,
    prefs: &BrowsePreferences,
) -> BTreeMap<TeamKey, Identity> {
    snapshot
        .detected_channels
        .iter()
        .filter(|(key, id)| {
            store.channel_availability(id) == Some(true)
                && key.league() == Some(&league.0)
                && !prefs.team_channels.contains_key(*key)
        })
        .map(|(key, feed)| (key.clone(), feed.clone()))
        .collect()
}

fn candidates<'a>(
    store: SportsStore,
    snapshot: &'a Snapshot,
    team: &TeamKey,
    current: Option<&Identity>,
) -> Vec<&'a TeamFeed> {
    let mut feeds: Vec<_> = snapshot
        .team_feeds
        .iter()
        .filter(|feed| store.eligible_feed(feed, team))
        .collect();
    feeds.sort_by_key(|feed| {
        (
            Some(&feed.channel) != current,
            feed.team.as_ref() != Some(team),
            &feed.name,
            &feed.source,
        )
    });
    feeds
}

impl SportsStore {
    fn team_channel_rows(self, league: &LeagueKey) -> Option<PanelRows> {
        let snapshot = self.snapshot();
        let prefs = self.organization.get()?;
        let mut rows = Rows::default();
        let missing = suggestions(self, &snapshot, league, &prefs);
        if !missing.is_empty() {
            rows.titled(
                SportsItem::SaveTeamChannels(id(&missing)),
                tr("Save suggested channels").into(),
            );
        }
        for (team, detected) in &snapshot.detected_channels {
            if team.league() != Some(&league.0) || self.channel_availability(detected) != Some(true)
            {
                continue;
            }
            let preferred = prefs.team_channels.get(team);
            let feed = snapshot.team_feeds.iter().find(|feed| {
                &feed.channel == preferred.unwrap_or(detected) && self.eligible_feed(feed, team)
            });
            let subtitle =
                feed.map_or_else(|| tr("Unavailable").into(), |f| self.feed_label(&f.name));
            rows.action(
                SportsItem::PreferredChannel(id(team)),
                PanelLine {
                    title: self.team_name(team),
                    subtitle,
                    hint: Some(
                        tr(if preferred.is_some() {
                            "Preferred channel"
                        } else {
                            "Automatic"
                        })
                        .into(),
                    ),
                    ..PanelLine::default()
                },
            );
        }
        (!rows.rows.is_empty()).then(|| PanelRows {
            kicker: league_name(league).to_owned(),
            title: tr("Team channels").into(),
            rows: rows.rows,
            ..PanelRows::default()
        })
    }

    fn feed_rows(self, team: &TeamKey, page: usize) -> Option<PanelRows> {
        let snapshot = self.snapshot();
        let prefs = self.organization.get()?;
        let current = prefs.team_channels.get(team);
        let feeds = candidates(self, &snapshot, team, current);
        let first = page.min(feeds.len().saturating_sub(1) / FEED_PAGE) * FEED_PAGE;
        let mut rows = Rows::default();
        let label = |name: String, selected: bool| {
            if selected {
                trf("Selected · {state}", &[("state", name.as_str().into())])
            } else {
                name
            }
        };
        rows.titled(
            SportsItem::AutomaticFeed,
            label(tr("Automatic").into(), current.is_none()),
        );
        for feed in feeds.iter().skip(first).take(FEED_PAGE) {
            rows.action(
                SportsItem::PreferFeed(id(&feed.channel)),
                PanelLine {
                    title: label(self.feed_label(&feed.name), current == Some(&feed.channel)),
                    subtitle: feed.source.clone(),
                    hint: (current == Some(&feed.channel))
                        .then(|| tr("Preferred channel").to_owned()),
                    ..PanelLine::default()
                },
            );
        }
        if first + FEED_PAGE < feeds.len() {
            rows.titled(SportsItem::ShowMoreChannels, tr("Next").into());
        }
        if first > 0 {
            rows.titled(SportsItem::PreviousChannels, tr("Previous").into());
        }
        Some(PanelRows {
            kicker: self.team_name(team),
            title: tr("Preferred channel").into(),
            initial: current
                .filter(|_| {
                    first == 0 && feeds.first().is_some_and(|f| Some(&f.channel) == current)
                })
                .map(|key| SportsItem::PreferFeed(id(key))),
            rows: rows.rows,
            ..PanelRows::default()
        })
    }

    fn choose_feed(self, panel: &Panel, item: SportsItem) -> PanelOutcome {
        let Some(current) = self.organization.get_untracked() else {
            return PanelOutcome::Stay;
        };
        if self.organization_pending.get_untracked() {
            return PanelOutcome::Stay;
        }
        let mut prefs = (*current).clone();
        let snapshot = self.snapshot();
        match panel {
            Panel::TeamChannels(league) => {
                if let SportsItem::PreferredChannel(key) = item
                    && let Some(team) = snapshot
                        .detected_channels
                        .keys()
                        .find(|t| t.league() == Some(&league.0) && id(t) == key)
                    && snapshot
                        .detected_channels
                        .get(team)
                        .is_some_and(|id| self.channel_availability(id) == Some(true))
                {
                    return PanelOutcome::Open(Panel::PreferredChannel {
                        team: team.clone(),
                        page: 0,
                    });
                }
                let missing = suggestions(self, &snapshot, league, &prefs);
                if missing.is_empty() || item != SportsItem::SaveTeamChannels(id(&missing)) {
                    return PanelOutcome::Stay;
                }
                prefs.team_channels.extend(missing);
            }
            Panel::PreferredChannel { team, page } => {
                let feeds = candidates(self, &snapshot, team, prefs.team_channels.get(team));
                let page = (*page).min(feeds.len().saturating_sub(1) / FEED_PAGE);
                match item {
                    SportsItem::AutomaticFeed => {
                        prefs.team_channels.remove(team);
                    }
                    SportsItem::PreferFeed(key) => {
                        let Some(feed) = feeds
                            .iter()
                            .skip(page * FEED_PAGE)
                            .take(FEED_PAGE)
                            .find(|f| id(&f.channel) == key)
                        else {
                            return PanelOutcome::Stay;
                        };
                        prefs
                            .team_channels
                            .insert(team.clone(), feed.channel.clone());
                    }
                    SportsItem::ShowMoreChannels | SportsItem::PreviousChannels => {
                        let next = if item == SportsItem::ShowMoreChannels {
                            page.saturating_add(1)
                        } else {
                            page.saturating_sub(1)
                        };
                        let Some(feed) = feeds.get(next.saturating_mul(FEED_PAGE)) else {
                            return PanelOutcome::Stay;
                        };
                        return PanelOutcome::ChangeChannelPage(
                            Panel::PreferredChannel {
                                team: team.clone(),
                                page: next,
                            },
                            Some(SportsItem::PreferFeed(id(&feed.channel))),
                        );
                    }
                    _ => return PanelOutcome::Stay,
                }
            }
            _ => return PanelOutcome::Stay,
        }
        if prefs != *current {
            self.save_organization(prefs, true);
        }
        PanelOutcome::Back
    }
}
