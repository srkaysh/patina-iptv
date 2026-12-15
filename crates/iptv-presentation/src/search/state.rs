//! The search screen's state: query, history, results in tabs
//! (channels, programs and Sports where offered) and remote focus.
//!
//! The view renders this state and sends [`SearchAction`]s; the state
//! answers with a [`SearchEffect`] for the app to run (search, play, close).
//! Searching itself happens outside (debounced, possibly off the UI
//! thread) and comes back through [`SearchState::set_results`], which drops
//! answers to an older query. Focus is kept by result identity, so it
//! survives new results, "play and come back" ([`SearchState::resume`])
//! and tab switches.
//!
//! Where the app offers it ([`SearchState::with_filter`]), a filter row
//! below the tabs decides whether program results include finished
//! programs that cannot be replayed ([`SearchState::past_without_replay`];
//! off at first, kept while the screen is open). It replaced the
//! `search.include_past_without_catchup` setting (#282).

use iptv_core::sports::{Event, EventKey, EventStatus, WatchOption, WatchStatus};
use iptv_epg::UnixTime;

use iptv_search::ChannelHit;
use iptv_search::ProgramHit;
use iptv_search::Query;
use iptv_search::SearchHistory;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// No query: the history is shown.
    Idle,
    /// A search for the current query is pending; earlier results (if any)
    /// stay visible.
    Typing,
    Results,
    NoResults,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tab {
    #[default]
    Channels,
    Programs,
    Sports,
}

impl Tab {
    const ALL: [Tab; 3] = [Self::Channels, Self::Programs, Self::Sports];
}

/// One safe Sports discovery result, shared by both team rows and the event details.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SportsHit {
    /// Event identity, participants, and normalized game state.
    pub event: Event,
    /// Display name for a fixture without two opposing teams.
    pub event_label: Option<String>,
    /// Venue roles in the event's participant order, when known.
    pub roles: [iptv_core::sports::VenueRole; 2],
    /// Original event keys currently redirected to this event by verified evidence.
    pub aliases: Vec<EventKey>,
    /// Strongest local viewing option in the accepted lineup snapshot.
    pub watch: SportsWatch,
}

/// What a confirmed local airing can offer at the time of the search.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SportsWatch {
    /// No confirmed airing.
    #[default]
    Unlisted,
    /// A local listing has been found but cannot authorize playback.
    Unverified(WatchStatus),
    /// A verified option starts later.
    Upcoming,
    /// A verified airing can be watched now.
    Live,
    /// A verified past airing is within its channel's replay window.
    Replay,
    /// A verified past airing has no available replay.
    Aired,
}

impl SportsWatch {
    /// Choose the stronger Search label for another option of this event.
    /// The caller groups options by event key and samples `now` once per search.
    /// Probe replay exactly once for each confirmed, ended option, even if
    /// the current label wins. Ties keep the current label.
    #[must_use]
    pub fn consider(
        self,
        event: &Event,
        option: &WatchOption,
        now: i64,
        can_replay: impl FnOnce() -> bool,
    ) -> Self {
        let candidate = Self::classify(event, option, now, can_replay);
        if candidate.priority() > self.priority() {
            candidate
        } else {
            self
        }
    }

    fn classify(
        event: &Event,
        option: &WatchOption,
        now: i64,
        can_replay: impl FnOnce() -> bool,
    ) -> Self {
        if option.status != WatchStatus::Confirmed {
            return Self::Unverified(option.status);
        }
        if option.airing.contains(now) {
            if event.status == EventStatus::Final {
                Self::Aired
            } else if event.interval.is_some_and(|range| now < range.start()) {
                Self::Upcoming
            } else {
                Self::Live
            }
        } else if now < option.airing.start() {
            Self::Upcoming
        } else if can_replay() {
            Self::Replay
        } else {
            Self::Aired
        }
    }

    fn priority(self) -> u8 {
        match self {
            Self::Live => 7,
            Self::Replay => 6,
            Self::Upcoming => 5,
            Self::Aired => 4,
            Self::Unverified(WatchStatus::Confirmed | WatchStatus::Possible) => 3,
            Self::Unverified(WatchStatus::Stale) => 2,
            Self::Unverified(WatchStatus::Restricted) => 1,
            Self::Unlisted => 0,
        }
    }
}

/// Identity of a result, stable across searches.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ResultId {
    Channel(iptv_search::ChannelId),
    Program {
        channel: iptv_search::ChannelId,
        start: UnixTime,
        end: UnixTime,
    },
    Sports(EventKey),
}

impl ResultId {
    /// Both bounds distinguish a selected occurrence from a revised listing.
    pub fn program(hit: &ProgramHit) -> Self {
        Self::Program {
            channel: hit.identity.clone(),
            start: hit.start,
            end: hit.end,
        }
    }

    pub fn matches_program(&self, hit: &ProgramHit) -> bool {
        matches!(self, Self::Program {channel, start, end}
            if *channel == hit.identity && *start == hit.start && *end == hit.end)
    }

    /// The channel carried by guide results. A Sports result carries only a fixture identity.
    pub fn channel(&self) -> Option<&iptv_search::ChannelId> {
        match self {
            ResultId::Channel(channel) | ResultId::Program { channel, .. } => Some(channel),
            ResultId::Sports(_) => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Focus {
    /// The query field (and the on-screen keyboard when shown).
    Input,
    /// A history entry, by its text.
    History(String),
    /// The Channels / Programs tab row.
    Tabs,
    /// The filter row below the tabs: finished programs without replay.
    Filter,
    Result(ResultId),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SearchAction {
    /// The query text changed (keyboard or voice).
    Type(String),
    Up,
    Down,
    Left,
    Right,
    Ok,
    Back,
    /// Empty the query.
    Clear,
    ShowKeyboard,
    /// The on-screen keyboard went away on its own (the platform closed
    /// it, or the field lost focus): nothing else changes.
    KeyboardHidden,
    /// A tap: focus `target` and do what OK does there. Ignored when the
    /// target is not on screen (an old history entry, a result gone).
    Pick(Focus),
    /// A tap on a tab label: show that tab (when it has results).
    ShowTab(Tab),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SearchEffect {
    None,
    /// Run both searches for this query, then call `set_results`.
    Search(String),
    /// Play the result. The state stays as it is for the return.
    Play(ResultId),
    /// Leave the search screen.
    Close,
}

/// `PartialEq` so a UI can hold it in a change-detecting signal.
#[derive(Clone, Debug, PartialEq)]
pub struct SearchState {
    query: String,
    phase: Phase,
    tab: Tab,
    focus: Focus,
    keyboard: bool,
    // A submitted query can get its first hits after the program index builds.
    enter_on_first_results: bool,
    channels: Vec<ChannelHit>,
    programs: Vec<ProgramHit>,
    sports: Vec<SportsHit>,
    /// Last focused result per tab.
    remembered: [Option<ResultId>; 3],
    history: SearchHistory,
    filter: bool,
    past_without_replay: bool,
}

impl SearchState {
    pub fn new(history: SearchHistory) -> Self {
        SearchState {
            query: String::new(),
            phase: Phase::Idle,
            tab: Tab::Channels,
            focus: Focus::Input,
            keyboard: true,
            enter_on_first_results: false,
            channels: Vec::new(),
            programs: Vec::new(),
            sports: Vec::new(),
            remembered: [None, None, None],
            history,
            filter: false,
            past_without_replay: false,
        }
    }

    /// Offers the filter row ([`Focus::Filter`]) below the tabs.
    pub fn with_filter(mut self) -> Self {
        self.filter = true;
        self
    }

    /// Program results include finished programs that cannot be replayed.
    pub fn past_without_replay(&self) -> bool {
        self.past_without_replay
    }

    /// The filter row is shown: offered, and there is a query.
    pub fn filter_shown(&self) -> bool {
        self.filter && self.phase != Phase::Idle && self.tab != Tab::Sports
    }

    fn toggle_filter(&mut self) -> SearchEffect {
        if !self.filter_shown() {
            return SearchEffect::None;
        }
        self.past_without_replay = !self.past_without_replay;
        self.phase = Phase::Typing;
        SearchEffect::Search(self.query.clone())
    }

    pub fn query(&self) -> &str {
        &self.query
    }
    pub fn phase(&self) -> Phase {
        self.phase
    }
    pub fn tab(&self) -> Tab {
        self.tab
    }
    pub fn focus(&self) -> &Focus {
        &self.focus
    }
    pub fn keyboard_visible(&self) -> bool {
        self.keyboard
    }
    pub fn channels(&self) -> &[ChannelHit] {
        &self.channels
    }
    pub fn programs(&self) -> &[ProgramHit] {
        &self.programs
    }
    /// Sports hits for the current query.
    pub fn sports(&self) -> &[SportsHit] {
        &self.sports
    }
    pub fn history(&self) -> &SearchHistory {
        &self.history
    }
    pub fn history_mut(&mut self) -> &mut SearchHistory {
        &mut self.history
    }

    /// Result count of a tab (for its label).
    pub fn count(&self, tab: Tab) -> usize {
        match tab {
            Tab::Channels => self.channels.len(),
            Tab::Programs => self.programs.len(),
            Tab::Sports => self.sports.len(),
        }
    }

    fn id_at(&self, tab: Tab, i: usize) -> Option<ResultId> {
        match tab {
            Tab::Channels => self
                .channels
                .get(i)
                .map(|h| ResultId::Channel(h.identity.clone())),
            Tab::Programs => self.programs.get(i).map(ResultId::program),
            Tab::Sports => self
                .sports
                .get(i)
                .map(|hit| ResultId::Sports(hit.event.key.clone())),
        }
    }

    fn position(&self, tab: Tab, id: &ResultId) -> Option<usize> {
        (0..self.count(tab)).find(|&i| self.id_at(tab, i).as_ref() == Some(id))
    }

    fn current_sports_result(&self, id: &ResultId) -> Option<ResultId> {
        let ResultId::Sports(key) = id else {
            return None;
        };
        self.sports
            .iter()
            .find(|hit| &hit.event.key == key || hit.aliases.contains(key))
            .map(|hit| ResultId::Sports(hit.event.key.clone()))
    }

    /// Where focus goes in `tab`: the remembered result if still there, a
    /// result on the same channel, else the first.
    fn landing(&self, tab: Tab) -> Option<ResultId> {
        let first = self.id_at(tab, 0)?;
        let Some(want) = self.remembered[tab as usize].as_ref() else {
            return Some(first);
        };
        if tab == Tab::Sports {
            return self.current_sports_result(want).or(Some(first));
        }
        if self.position(tab, want).is_some() {
            return Some(want.clone());
        }
        want.channel()
            .and_then(|channel| {
                (0..self.count(tab))
                    .filter_map(|i| self.id_at(tab, i))
                    .find(|id| id.channel() == Some(channel))
            })
            .or(Some(first))
    }

    fn focus_result(&mut self, id: ResultId) {
        let previous = self.remembered[self.tab as usize].as_ref();
        let retains_original = self.tab == Tab::Sports
            && previous
                .and_then(|old| self.current_sports_result(old))
                .as_ref()
                == Some(&id);
        if !retains_original {
            self.remembered[self.tab as usize] = Some(id.clone());
        }
        self.focus = Focus::Result(id);
    }

    fn enter_results(&mut self) {
        match self.landing(self.tab) {
            Some(id) => self.focus_result(id),
            None => self.focus = Focus::Input,
        }
    }

    /// Delivers results for `query`; ignored (returns `false`) when the
    /// query has changed since.
    pub fn set_results(
        &mut self,
        query: &str,
        channels: Vec<ChannelHit>,
        programs: Vec<ProgramHit>,
    ) -> bool {
        self.set_results_with_sports(query, channels, programs, Vec::new())
    }

    /// Delivers an atomic result set with Sports discovery when the host offers it.
    pub fn set_results_with_sports(
        &mut self,
        query: &str,
        channels: Vec<ChannelHit>,
        programs: Vec<ProgramHit>,
        sports: Vec<SportsHit>,
    ) -> bool {
        if query != self.query || self.phase == Phase::Idle {
            return false;
        }
        self.channels = channels;
        self.programs = programs;
        self.sports = sports;
        self.phase = if Tab::ALL.iter().all(|tab| self.count(*tab) == 0) {
            Phase::NoResults
        } else {
            Phase::Results
        };
        if self.count(self.tab) == 0
            && let Some(tab) = self.adjacent_tab(1)
        {
            self.tab = tab;
        }
        match self.focus.clone() {
            Focus::Result(_) | Focus::Tabs if self.phase == Phase::NoResults => {
                self.focus = if self.filter_shown() {
                    Focus::Filter
                } else {
                    Focus::Input
                }
            }
            Focus::Result(_) => self.enter_results(),
            Focus::Filter if !self.filter_shown() => self.focus = Focus::Tabs,
            Focus::Input if self.enter_on_first_results && self.phase == Phase::Results => {
                self.enter_on_first_results = false;
                self.enter_results();
            }
            _ => {}
        }
        true
    }

    /// Back from playback: the keyboard stays hidden, focus and query are
    /// kept, and the results are refreshed (airing states move with time).
    pub fn resume(&mut self) -> SearchEffect {
        self.keyboard = false;
        self.enter_on_first_results = false;
        if self.phase == Phase::Idle {
            SearchEffect::None
        } else {
            self.phase = Phase::Typing;
            SearchEffect::Search(self.query.clone())
        }
    }

    pub fn apply(&mut self, action: SearchAction) -> SearchEffect {
        self.apply_with_history(action, |_| {})
    }

    /// Reports a deliberate search even when it was already the newest entry.
    /// The host can record the query before acting on the returned effect.
    pub fn apply_with_history(
        &mut self,
        action: SearchAction,
        record: impl FnOnce(&str),
    ) -> SearchEffect {
        if !matches!(action, SearchAction::KeyboardHidden) {
            self.enter_on_first_results = false;
        }
        match action {
            SearchAction::Type(q) => self.set_query(q),
            SearchAction::Clear => {
                self.keyboard = true;
                self.set_query(String::new())
            }
            SearchAction::ShowKeyboard => {
                self.keyboard = true;
                self.focus = Focus::Input;
                SearchEffect::None
            }
            SearchAction::Ok => self.ok(record),
            SearchAction::Back => self.back(),
            SearchAction::Up => {
                self.step(-1);
                SearchEffect::None
            }
            SearchAction::Down => {
                self.step(1);
                SearchEffect::None
            }
            SearchAction::Left | SearchAction::Right => {
                self.switch_tab(if action == SearchAction::Left { -1 } else { 1 });
                SearchEffect::None
            }
            SearchAction::KeyboardHidden => {
                self.keyboard = false;
                SearchEffect::None
            }
            SearchAction::Pick(target) => self.pick(target, record),
            SearchAction::ShowTab(tab) => {
                self.show_tab(tab);
                SearchEffect::None
            }
        }
    }

    fn pick(&mut self, target: Focus, record: impl FnOnce(&str)) -> SearchEffect {
        match target {
            Focus::Input => self.apply(SearchAction::ShowKeyboard),
            Focus::History(entry) if self.phase == Phase::Idle => {
                if !self.history.entries().contains(&entry) {
                    return SearchEffect::None;
                }
                self.focus = Focus::History(entry);
                self.ok(record)
            }
            Focus::Result(id) => {
                if !self.focus_listed(&id) {
                    return SearchEffect::None;
                }
                self.keyboard = false;
                self.ok(record)
            }
            Focus::Filter if self.filter_shown() => {
                self.keyboard = false;
                self.focus = Focus::Filter;
                self.toggle_filter()
            }
            Focus::History(_) | Focus::Tabs | Focus::Filter => SearchEffect::None,
        }
    }

    /// Focuses result `id` on its tab, without acting on it, when the
    /// results list it; returns whether they do. For an app that keeps a
    /// focus across results it replaced itself (a guide rebuilt under them).
    pub fn focus_listed(&mut self, id: &ResultId) -> bool {
        let tab = match id {
            ResultId::Channel(_) => Tab::Channels,
            ResultId::Program { .. } => Tab::Programs,
            ResultId::Sports(_) => Tab::Sports,
        };
        if self.phase == Phase::Idle || self.position(tab, id).is_none() {
            return false;
        }
        self.enter_on_first_results = false;
        self.tab = tab;
        self.focus_result(id.clone());
        true
    }

    fn show_tab(&mut self, tab: Tab) {
        if self.phase == Phase::Idle || self.count(tab) == 0 {
            return;
        }
        self.tab = tab;
        if matches!(self.focus, Focus::Result(_)) {
            self.enter_results();
        } else {
            self.focus = Focus::Tabs;
        }
    }

    fn set_query(&mut self, q: String) -> SearchEffect {
        self.query = q;
        self.focus = Focus::Input;
        if Query::parse(&self.query).is_empty() {
            self.phase = Phase::Idle;
            self.channels.clear();
            self.programs.clear();
            self.sports.clear();
            self.remembered = [None, None, None];
            SearchEffect::None
        } else {
            self.phase = Phase::Typing;
            SearchEffect::Search(self.query.clone())
        }
    }

    fn ok(&mut self, record: impl FnOnce(&str)) -> SearchEffect {
        match self.focus.clone() {
            Focus::Input if self.phase != Phase::Idle => {
                self.keyboard = false;
                if self.history.push(&self.query) {
                    record(self.query.trim());
                }
                if self.phase == Phase::Results {
                    self.enter_results();
                } else {
                    self.enter_on_first_results = true;
                }
                SearchEffect::None
            }
            Focus::Input => SearchEffect::None,
            Focus::History(entry) => {
                self.keyboard = false;
                if self.history.push(&entry) {
                    record(entry.trim());
                }
                self.enter_on_first_results = true;
                self.set_query(entry)
            }
            Focus::Tabs => {
                self.enter_results();
                SearchEffect::None
            }
            Focus::Filter => self.toggle_filter(),
            Focus::Result(id) => {
                if self.history.push(&self.query) {
                    record(self.query.trim());
                }
                SearchEffect::Play(id)
            }
        }
    }

    fn back(&mut self) -> SearchEffect {
        if self.keyboard && self.phase != Phase::Idle {
            self.keyboard = false;
        } else if self.focus != Focus::Input {
            self.focus = Focus::Input;
        } else {
            return SearchEffect::Close;
        }
        SearchEffect::None
    }

    fn step(&mut self, dir: isize) {
        let has_results = matches!(self.phase, Phase::Results | Phase::Typing)
            && Tab::ALL.iter().any(|tab| self.count(*tab) > 0);
        match self.focus.clone() {
            Focus::Input if dir > 0 && self.phase == Phase::Idle => {
                if let Some(e) = self.history.entries().first() {
                    self.focus = Focus::History(e.clone());
                }
            }
            Focus::Input if dir > 0 && has_results => self.focus = Focus::Tabs,
            Focus::Input if dir > 0 && self.filter_shown() => self.focus = Focus::Filter,
            Focus::Input => {}
            Focus::History(e) => {
                let entries = self.history.entries();
                let i = entries.iter().position(|x| *x == e).unwrap_or(0);
                self.focus = match i.checked_add_signed(dir) {
                    None => Focus::Input,
                    Some(j) => Focus::History(entries.get(j).unwrap_or(&e).clone()),
                };
            }
            Focus::Tabs if dir < 0 => self.focus = Focus::Input,
            Focus::Tabs if self.filter_shown() => self.focus = Focus::Filter,
            Focus::Tabs => self.enter_results(),
            Focus::Filter if dir < 0 && has_results => self.focus = Focus::Tabs,
            Focus::Filter if dir < 0 => self.focus = Focus::Input,
            Focus::Filter if self.count(self.tab) > 0 => self.enter_results(),
            Focus::Filter => {}
            Focus::Result(id) => {
                let i = self.position(self.tab, &id).unwrap_or(0);
                match i.checked_add_signed(dir) {
                    None if self.filter_shown() => self.focus = Focus::Filter,
                    None => self.focus = Focus::Tabs,
                    Some(j) => {
                        if let Some(next) = self.id_at(self.tab, j) {
                            self.focus_result(next);
                        }
                    }
                }
            }
        }
    }

    fn adjacent_tab(&self, direction: isize) -> Option<Tab> {
        let at = self.tab as isize;
        let count = Tab::ALL.len() as isize;
        (1..count)
            .map(|step| Tab::ALL[(at + direction * step).rem_euclid(count) as usize])
            .find(|tab| self.count(*tab) > 0)
    }

    fn switch_tab(&mut self, direction: isize) {
        if !matches!(self.focus, Focus::Tabs | Focus::Result(_)) {
            return;
        }
        if let Some(tab) = self.adjacent_tab(direction) {
            self.show_tab(tab);
        }
    }
}

#[cfg(test)]
#[path = "state_tests.rs"]
mod tests;
