use iptv_core::sports::{BrowsePreferences, LeagueKey, TeamKey};
use iptv_presentation::sports::Follow;
use iptv_runtime::sports::{league_enabled, team_enabled};

use super::*;

mod panel;

fn panel_follow(follow: SportsFollow) -> Follow {
    match follow {
        SportsFollow::Team(team) => Follow::Team(team),
        SportsFollow::League(league) => Follow::League(league),
    }
}

impl Snapshot {
    fn known_team(&self, key: &TeamKey) -> Option<&Team> {
        self.events
            .iter()
            .flat_map(|event| &event.participants)
            .chain(self.directory.values().flatten())
            .find(|team| &team.key == key)
    }
}

/// What a team's, a group's or the hidden items' panel offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum OptionAction {
    Favorite(SportsFollow, FollowState),
    Hide,
    Earlier,
    Later,
    ManageHidden,
    TeamChannels,
    PreferredChannel(TeamKey),
    ShowLeague(LeagueKey),
    ShowTeam(TeamKey),
    GameDetails(EventKey),
}

#[cfg(feature = "test-support")]
static RESTORED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether the saved Sports preferences have reached the hub in this process.
/// Until they have, OK takes a feed as if none were saved.
#[cfg(feature = "test-support")]
pub fn preferences_restored() -> bool {
    RESTORED.load(std::sync::atomic::Ordering::SeqCst)
}

impl SportsStore {
    pub(crate) fn restore_organization(
        self,
        preferences: Option<BrowsePreferences>,
        invalidate: bool,
    ) {
        if invalidate {
            self.organization_loaded.replace(false);
            return;
        }
        let first_read = !self.organization_loaded.get();
        if preferences.is_some() || self.organization.with_untracked(Option::is_none) {
            self.organization_loaded.replace(true);
        }
        if (first_read || self.organization.with_untracked(Option::is_none))
            && let Some(preferences) = preferences
        {
            batch(|| {
                self.organization.set(Some(Rc::new(preferences)));
                self.reconcile();
            });
            #[cfg(feature = "test-support")]
            RESTORED.store(true, std::sync::atomic::Ordering::SeqCst);
        } else if first_read {
            self.reconcile();
        }
    }

    /// A group's rows: the fan's teams, then live games, then by kickoff,
    /// then certified empty rows, with the viewer's own team order over that.
    pub(crate) fn rows<'a>(
        self,
        events: &'a [Event],
        absences: &'a [sports::Absence],
    ) -> Vec<sports::Row<'a>> {
        let mut rows = sports::rows_with_absences(events, absences);
        let favorites = self
            .snapshot
            .with(|snapshot| snapshot.follows.teams.clone());
        sports::order_rows(&mut rows, &favorites, self.now.get());
        self.organization.with(|preferences| {
            if let Some(preferences) = preferences {
                rows.retain(|row| {
                    !row.key
                        .team()
                        .is_some_and(|team| preferences.hidden_teams.contains_key(team))
                });
                rows.sort_by_cached_key(|row| {
                    if let Some(team) = row.key.team() {
                        position(&preferences.team_order, team)
                    } else {
                        usize::MAX
                    }
                });
            }
        });
        if self.agenda.get() {
            rows.sort_by_key(|row| {
                !row.absence
                    .is_some_and(|absence| favorites.contains(&absence.team.key))
            });
        }
        rows
    }

    fn team_name(self, key: &TeamKey) -> String {
        self.snapshot.with(|snapshot| {
            snapshot.known_team(key).map_or_else(
                || {
                    self.organization.with(|preferences| {
                        preferences
                            .as_ref()
                            .and_then(|preferences| preferences.hidden_teams.get(key).cloned())
                            .unwrap_or_else(|| {
                                key.0.rsplit([':', '/']).next().unwrap_or(&key.0).to_owned()
                            })
                    })
                },
                |team| team.name.clone(),
            )
        })
    }

    /// A press on a team: plays or opens its game, or its empty-row panel.
    pub(crate) fn activate_team(self, row: &RowKey) {
        let Some(team) = row.team() else {
            return;
        };
        if matches!(row, RowKey::IdleTeam(_)) || self.focus_team(team).is_none() {
            self.press_absence(team);
        } else {
            self.activate_focused();
        }
    }

    fn focus_team(self, team: &TeamKey) -> Option<EventKey> {
        self.entry_focus_pending.replace(false);
        let mut focus = self.focus.get_untracked();
        let events = self.group_events(&focus.group);
        let key = RowKey::Team(team.clone());
        let row = self
            .rows(&events, &[])
            .into_iter()
            .find(|row| row.key == key)?;
        let now = self.now.get_untracked();
        let snapshot = self.snapshot();
        let live = row.events.iter().find(|event| {
            snapshot
                .options
                .iter()
                .any(|choice| choice.in_schedule && choice.option.confirms_live(&event.key, now))
        });
        if let Some(event) = live {
            focus.select(&row, event);
        } else {
            focus.now(std::slice::from_ref(&row), now);
        }
        let event = focus.event.clone()?;
        let start = row
            .events
            .iter()
            .find(|candidate| candidate.key == event)
            .and_then(|candidate| candidate.interval.map(Interval::start));
        batch(|| {
            self.focus.set(focus);
            self.request_pan(start);
        });
        Some(event)
    }

    pub(crate) fn open_group_options(self, group: GroupKey) {
        if self.groups().contains(&group) {
            self.open_options(Panel::Group(group));
        }
    }

    fn open_options(self, panel: Panel) {
        if !self.option_actions(&panel).is_empty() {
            batch(|| {
                self.cancel_playback();
                if let Panel::Group(group) = &panel
                    && &self.focus.get_untracked().group != group
                {
                    self.select_group(group.clone());
                    self.panel.set(Pane::Groups);
                }
                self.open_panel(panel);
            });
        }
    }

    fn options(self, target: &Panel) -> Vec<OptionAction> {
        use OptionAction::*;
        let mut actions = Vec::new();
        let follows = &self.snapshot().follows;
        let preferences = self.organization.get();
        let editable = preferences.is_some() && !self.organization_pending.get();
        let mut hidden_leagues = preferences
            .iter()
            .flat_map(|preferences| &preferences.hidden_leagues)
            .filter(|league| league_enabled(&league.0));
        let mut hidden_teams = preferences
            .iter()
            .flat_map(|preferences| preferences.hidden_teams.keys())
            .filter(|team| team_enabled(team));
        match target {
            Panel::Group(GroupKey::League(league)) => {
                if league.0 != "other" {
                    actions.push(Favorite(
                        SportsFollow::League(league.clone()),
                        toggle_follow(follows.leagues.contains(league)),
                    ));
                }
                if editable {
                    if self.snapshot().detected_channels.iter().any(|(team, id)| {
                        team.league() == Some(league.0.as_str())
                            && self.channel_availability(id) == Some(true)
                    }) {
                        actions.push(TeamChannels);
                    }
                    let leagues = self.league_keys();
                    if let Some(at) = leagues.iter().position(|other| other == league) {
                        actions.push(Hide);
                        if at > 0 {
                            actions.push(Earlier);
                        }
                        if at + 1 < leagues.len() {
                            actions.push(Later);
                        }
                    }
                }
            }
            Panel::Team { team: key, .. } => {
                actions.push(Favorite(
                    SportsFollow::Team(key.clone()),
                    toggle_follow(follows.teams.contains(key)),
                ));
                if editable {
                    if self
                        .snapshot()
                        .team_feeds
                        .iter()
                        .any(|feed| self.eligible_feed(feed, key))
                        || preferences
                            .as_ref()
                            .is_some_and(|prefs| prefs.team_channels.contains_key(key))
                    {
                        actions.push(PreferredChannel(key.clone()));
                    }
                    if self.agenda.get() {
                        let group = self.focus().group;
                        if self
                            .group_events(&group)
                            .iter()
                            .any(|event| event.participants.iter().any(|team| &team.key == key))
                            || self.absences(&group).iter().any(|row| &row.team.key == key)
                        {
                            actions.push(Hide);
                        }
                    } else {
                        let teams = self.team_keys();
                        if let Some(at) = teams.iter().position(|other| other == key) {
                            actions.push(Hide);
                            if at > 0 {
                                actions.push(Earlier);
                            }
                            if at + 1 < teams.len() {
                                actions.push(Later);
                            }
                        }
                    }
                }
            }
            Panel::Hidden => {
                if editable {
                    actions.extend(hidden_leagues.cloned().map(ShowLeague));
                    actions.extend(hidden_teams.cloned().map(ShowTeam));
                }
            }
            Panel::Group(_) => {
                if hidden_leagues.next().is_some() || hidden_teams.next().is_some() {
                    actions.push(ManageHidden);
                }
            }
            Panel::PreferredChannel { .. }
            | Panel::TeamChannels(_)
            | Panel::Game { .. }
            | Panel::CandidatesExhausted(_)
            | Panel::ChannelAnswer { .. }
            | Panel::Absence(_)
            | Panel::Unfollow(_) => {}
        }
        actions
    }

    /// A team's options from its row (long press, right-click, Menu).
    pub(crate) fn open_team_options(self, key: TeamKey) {
        self.focus_team(&key);
        self.open_options(Panel::Team {
            team: key,
            game: None,
        });
    }

    /// The options a team's, a group's or the hidden items' panel offers.
    fn option_actions(self, target: &Panel) -> Vec<OptionAction> {
        let mut actions = self.options(target);
        if let Panel::Team { team, game: None } = target {
            let focus = self.focus();
            if focus.row == Some(RowKey::Team(team.clone()))
                && let Some(event) = focus.event
            {
                actions.insert(0, OptionAction::GameDetails(event));
            }
        }
        actions
    }

    /// Acts on an option. Returns the panel to open next, if any.
    fn apply_option(self, target: &Panel, action: OptionAction) -> Option<Panel> {
        use OptionAction::*;
        if !self.option_actions(target).contains(&action) {
            return None;
        }
        match action {
            Favorite(follow, FollowState::Unfollowed) => {
                return Some(Panel::Unfollow(panel_follow(follow)));
            }
            Favorite(follow, state) => self.follow(follow, state),
            GameDetails(event) => {
                let team = match target {
                    Panel::Team { team, .. } => Some(team.clone()),
                    _ => None,
                };
                return Some(Panel::Game {
                    event,
                    team,
                    channel_page: 0,
                });
            }
            TeamChannels => {
                if let Panel::Group(GroupKey::League(league)) = target {
                    return Some(Panel::TeamChannels(league.clone()));
                }
            }
            PreferredChannel(team) => return Some(Panel::PreferredChannel { team, page: 0 }),
            ManageHidden => return Some(Panel::Hidden),
            _ => self.edit_organization(target.clone(), action),
        }
        None
    }

    fn edit_organization(self, target: Panel, action: OptionAction) {
        use OptionAction::*;
        let Some(current) = self.organization.get_untracked() else {
            return;
        };
        let mut preferences = (*current).clone();
        match (target, action) {
            (Panel::Group(GroupKey::League(league)), Hide) => {
                preferences.hidden_leagues.insert(league);
            }
            (Panel::Team { team, .. }, Hide) => {
                let name = self.team_name(&team);
                preferences.hidden_teams.insert(team, name);
            }
            (Panel::Group(GroupKey::League(league)), action @ (Earlier | Later)) => {
                reorder(
                    &mut preferences.league_order,
                    self.league_keys(),
                    &league,
                    action == Later,
                );
            }
            (Panel::Team { team, .. }, action @ (Earlier | Later)) => {
                reorder(
                    &mut preferences.team_order,
                    self.team_keys(),
                    &team,
                    action == Later,
                );
            }
            (_, ShowLeague(league)) => {
                preferences.hidden_leagues.remove(&league);
            }
            (_, ShowTeam(team)) => {
                preferences.hidden_teams.remove(&team);
            }
            _ => return,
        }
        self.save_organization(preferences, false);
    }

    fn save_organization(self, preferences: BrowsePreferences, reload: bool) {
        if !self.organization_loaded.get() {
            self.reload();
            return;
        }
        self.organization_pending.set(true);
        let (run, save) = self
            .hooks
            .with(|hooks| (Rc::clone(&hooks.spawn), Rc::clone(&hooks.save_organization)));
        run(Box::pin(async move {
            let saved = save(preferences.clone()).await;
            batch(|| {
                if self.organization_pending.try_set(false) && saved {
                    self.organization.set(Some(Rc::new(preferences)));
                    self.reconcile();
                    if reload {
                        self.reload();
                    }
                }
            });
        }));
    }

    fn team_keys(self) -> Vec<TeamKey> {
        let group = self.focus().group;
        let (events, absences) = (self.group_events(&group), self.absences(&group));
        let mut seen = BTreeSet::new();
        self.rows(&events, &absences)
            .into_iter()
            .filter_map(|row| row.key.team().cloned())
            .filter(|team| seen.insert(team.clone()))
            .collect()
    }
}

pub(super) fn position<T: PartialEq>(order: &[T], key: &T) -> usize {
    order
        .iter()
        .position(|item| item == key)
        .unwrap_or(usize::MAX)
}

fn reorder<T: Clone + Ord>(order: &mut Vec<T>, mut visible: Vec<T>, key: &T, later: bool) {
    let Some(at) = visible.iter().position(|item| item == key) else {
        return;
    };
    let next = neighbor(at, visible.len(), later);
    visible.swap(at, next);
    let present: BTreeSet<_> = visible.iter().cloned().collect();
    let mut new_order = visible.into_iter();
    for item in order.iter_mut().filter(|item| present.contains(*item)) {
        if let Some(replacement) = new_order.next() {
            *item = replacement;
        }
    }
    order.extend(new_order);
}
