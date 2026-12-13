//! Provider assignments use the normal Settings rows, text editor and back stack.
use super::*;
use crate::kit::sports_words::league_name;
use iptv_core::sports::{
    LeagueKey,
    leagues::{EmptyRows, LEAGUES},
    mappings::{Binding, Entry, Item, Priority, Subject, Target},
};
use presentation_settings::mappings::{Action as Pick, Browser, Filter, LIMIT, Page as View};

#[derive(Clone, PartialEq)]
struct Line {
    action: Pick,
    title: String,
    note: String,
    value: String,
}

impl Line {
    fn new(action: Pick, title: impl Into<String>) -> Self {
        Self {
            action,
            title: title.into(),
            note: String::new(),
            value: String::new(),
        }
    }
}

fn priority_label(priority: Priority) -> &'static str {
    match priority {
        Priority::Preferred => tr("Preferred"),
        Priority::Fallback => tr("Fallback"),
        Priority::Ignore => tr("Ignore suggestion"),
    }
}

fn targets() -> Vec<(Target, String, String)> {
    let mut entries = Vec::new();
    let mut sports = std::collections::BTreeMap::new();
    for league in LEAGUES
        .iter()
        .filter(|l| iptv_runtime::sports::league_enabled(l.key))
    {
        let key = LeagueKey(league.key.into());
        let name = league_name(&key).to_owned();
        if let Some(espn) = league.espn
            && let Some(sport) = crate::kit::sports_words::sport_label(espn)
        {
            sports.insert(espn.sport, sport);
        }
        entries.push((
            Target::League(key.clone()),
            name.clone(),
            tr("League").to_owned(),
        ));
        for team in iptv_runtime::sports::listed_teams(&key, EmptyRows::AllTeams) {
            entries.push((Target::Team(team.key), team.name, name.clone()));
        }
    }
    entries.extend(sports.into_iter().map(|(key, name)| {
        (
            Target::Sport(key.into()),
            name.to_owned(),
            tr("Sport").to_owned(),
        )
    }));
    entries.sort_by_key(|(t, name, _)| {
        (
            match t {
                Target::Sport(_) => 0,
                Target::League(_) => 1,
                Target::Team(_) => 2,
            },
            name.clone(),
        )
    });
    entries
}

#[derive(Clone, PartialEq, Default)]
pub(super) struct EditorState {
    browser: Browser,
    entries: Rc<Vec<Entry>>,
    targets: Rc<Vec<(Target, String, String)>>,
    rows: Vec<Line>,
    busy: bool,
    failed: bool,
}

impl EditorState {
    fn focus(&self) -> usize {
        self.rows
            .iter()
            .position(|r| Some(&r.action) == self.browser.current.focus.as_ref())
            .unwrap_or(0)
    }

    fn entry(&self, subject: &Subject) -> Option<&Entry> {
        self.entries.iter().find(|e| &e.subject == subject)
    }

    fn target_name(&self, target: &Target) -> &str {
        self.targets
            .iter()
            .find(|(t, _, _)| t == target)
            .map_or(tr("Unavailable"), |(_, n, _)| n)
    }

    fn rebuild(&mut self) {
        let pos = &self.browser.current;
        let mut rows = vec![Line::new(Pick::Back, tr("Back"))];
        if self.busy || self.failed {
            if self.failed {
                rows.push(Line::new(Pick::Retry, tr("Retry")));
            } else {
                rows[0].value = tr("Loading…").into();
            }
            self.rows = rows;
            return;
        }
        if matches!(pos.page, View::List(_) | View::Targets(_)) {
            let mut search = Line::new(Pick::Search, tr("Search"));
            search.note = pos.query.clone();
            rows.push(search);
            if !pos.query.is_empty() {
                rows.push(Line::new(Pick::Clear, tr("Clear")));
            }
        }
        let query = iptv_search::fold(&pos.query);
        let matches = |name: &str, sub: &str| {
            query.is_empty() || iptv_search::fold(&format!("{name} {sub}")).contains(&query)
        };
        let start = rows.len();
        match &pos.page {
            View::Home => {
                for (kind, title) in [
                    (Filter::Review, tr("Review mappings")),
                    (Filter::Groups, tr("Groups")),
                    (Filter::Channels, tr("All channels")),
                ] {
                    let mut row = Line::new(Pick::Open(View::List(kind)), title);
                    row.value = self
                        .entries
                        .iter()
                        .filter(|e| included(e, kind))
                        .count()
                        .to_string();
                    rows.push(row);
                }
            }
            View::List(filter) => {
                for e in self
                    .entries
                    .iter()
                    .filter(|e| included(e, *filter) && matches(&e.name, &e.source_name))
                    .skip(pos.offset)
                    .take(LIMIT + 1)
                {
                    let mut row =
                        Line::new(Pick::Open(View::Item(e.subject.clone())), e.name.clone());
                    row.note = if *filter == Filter::Review {
                        let kind = match e.subject.item {
                            Item::Group(_) => tr("Groups"),
                            Item::Channel(_) => tr("Channel"),
                        };
                        format!("{kind} · {}", e.source_name)
                    } else {
                        e.source_name.clone()
                    };
                    if let Some(rule) = e.rules.first() {
                        row.value = if e.rules.len() > 1 {
                            format!("{} +{}", priority_label(rule.priority), e.rules.len() - 1)
                        } else {
                            priority_label(rule.priority).into()
                        };
                        row.note = format!("{} · {}", row.note, self.target_name(&rule.target));
                    } else if let Some(hint) = &e.detected {
                        row.value = tr("Automatic").into();
                        row.note = format!("{} · {}", row.note, self.target_name(hint));
                    }
                    rows.push(row);
                }
            }
            View::Item(subject) => {
                if let Some(entry) = self.entry(subject) {
                    rows.push(Line::new(
                        Pick::Open(View::Targets(subject.clone())),
                        tr("Add mapping"),
                    ));
                    let assigned = entry
                        .rules
                        .iter()
                        .map(|r| (&r.target, priority_label(r.priority)));
                    let inferred = entry
                        .detected
                        .iter()
                        .filter(|t| !entry.rules.iter().any(|r| &r.target == *t))
                        .map(|t| (t, tr("Automatic")));
                    for (target, status) in assigned.chain(inferred) {
                        let mut row = Line::new(
                            Pick::Open(View::Priority(subject.clone(), target.clone())),
                            self.target_name(target),
                        );
                        row.value = status.into();
                        rows.push(row);
                    }
                }
            }
            View::Targets(subject) => {
                for (target, name, detail) in self
                    .targets
                    .iter()
                    .filter(|(_, name, detail)| matches(name, detail))
                    .skip(pos.offset)
                    .take(LIMIT + 1)
                {
                    let mut row = Line::new(
                        Pick::Open(View::Priority(subject.clone(), target.clone())),
                        name.clone(),
                    );
                    row.note = detail.clone();
                    rows.push(row);
                }
            }
            View::Priority(subject, target) => {
                if let Some(entry) = self.entry(subject) {
                    let current = entry
                        .rules
                        .iter()
                        .find(|r| &r.target == target)
                        .map(|r| r.priority);
                    for priority in [Priority::Preferred, Priority::Fallback, Priority::Ignore] {
                        let label = priority_label(priority);
                        let title = if current == Some(priority) {
                            trf("Selected · {state}", &[("state", label.into())])
                        } else {
                            label.into()
                        };
                        rows.push(Line::new(Pick::Set(Some(priority)), title));
                    }
                    if current.is_some() {
                        rows.push(Line::new(Pick::Set(None), tr("Remove")));
                    }
                }
            }
        }
        if matches!(pos.page, View::List(_) | View::Targets(_)) {
            if rows.len() == start {
                rows[1].note = tr("Nothing found").into();
            }
            if rows.len() > start + LIMIT {
                rows.pop();
                rows.push(Line::new(Pick::Next, tr("Next")));
            }
            if pos.offset > 0 {
                rows.push(Line::new(Pick::Previous, tr("Previous")));
            }
        }
        if !rows
            .iter()
            .any(|r| Some(&r.action) == self.browser.current.focus.as_ref())
        {
            self.browser.current.focus = rows
                .get(start)
                .or_else(|| rows.get(1))
                .map(|r| r.action.clone());
        }
        self.rows = rows;
    }
}

pub(super) trait MappingView {
    fn footer(&self) -> String;
    fn rows(&self) -> Vec<SettingsRowView>;
    fn focused(&self) -> Option<RowId>;
    fn text(&self) -> Option<&str>;
}

impl MappingView for EditorState {
    fn footer(&self) -> String {
        match &self.browser.current.page {
            View::Home | View::List(_) => tr(
                "Choose preferred and fallback channels or groups for sports, leagues and teams.",
            )
            .into(),
            View::Item(s) | View::Targets(s) | View::Priority(s, _) => {
                let Some(e) = self.entry(s) else {
                    return tr("Unavailable").into();
                };
                if let View::Priority(_, t) = &self.browser.current.page {
                    format!("{} · {} · {}", e.source_name, e.name, self.target_name(t))
                } else {
                    format!("{} · {}", e.source_name, e.name)
                }
            }
        }
    }
    fn rows(&self) -> Vec<SettingsRowView> {
        self.rows
            .iter()
            .map(|r| SettingsRowView {
                id: Some(RowId::Mapping(self.browser.current.id(&r.action))),
                kind: SettingsRowKind::Button,
                title: r.title.clone(),
                note: r.note.clone(),
                value: r.value.clone(),
                lit: true,
                swatch: None,
            })
            .collect()
    }
    fn focused(&self) -> Option<RowId> {
        self.rows
            .get(self.focus())
            .map(|r| RowId::Mapping(self.browser.current.id(&r.action)))
    }
    fn text(&self) -> Option<&str> {
        self.browser.text.as_deref()
    }
}

fn included(entry: &Entry, filter: Filter) -> bool {
    match filter {
        Filter::Review => entry.detected.is_some() || !entry.rules.is_empty(),
        Filter::Channels => matches!(entry.subject.item, Item::Channel(_)),
        Filter::Groups => matches!(entry.subject.item, Item::Group(_)),
    }
}

pub(super) trait MappingControls {
    fn open_mappings(self);
    fn mapping_text(self, action: EditorAction);
    fn mapping_key(self, key: Key, tapped: Option<u64>);
}

impl MappingControls for SettingsStore {
    fn open_mappings(self) {
        let token = self.mapping_version.get_untracked().wrapping_add(1);
        self.mapping_version.set(token);
        let mut state = EditorState {
            busy: true,
            ..Default::default()
        };
        state.rebuild();
        self.mapping.set(Some(state));
        let request = self.port().mapping_catalog();
        self.tasks().spawn(Box::pin(async move {
            let result = request.await;
            if !self.owner.is_live() || self.mapping_version.get_untracked() != token {
                return;
            }
            self.mapping.update(|state| {
                let Some(state) = state else {
                    return;
                };
                state.busy = false;
                if let Some(mut entries) = result {
                    entries
                        .sort_by(|a, b| (&a.name, &a.source_name).cmp(&(&b.name, &b.source_name)));
                    state.entries = Rc::new(entries);
                    state.targets = Rc::new(targets());
                } else {
                    state.failed = true;
                }
                state.rebuild();
            });
        }));
    }

    fn mapping_text(self, action: EditorAction) {
        self.mapping.update(|state| {
            let Some(state) = state else {
                return;
            };
            match action {
                EditorAction::SetText(t) => state.browser.text = Some(t),
                EditorAction::Cancel => state.browser.text = None,
                EditorAction::Commit => {
                    if let Some(text) = state.browser.text.take() {
                        state.browser.filter(text);
                        state.rebuild();
                    }
                }
                _ => {}
            }
        });
        if !self.editing_text() {
            self.keyboard().dismiss_keyboard();
        }
    }

    fn mapping_key(self, key: Key, tapped: Option<u64>) {
        if self.editing_text() {
            match key {
                Key::Back => self.mapping_text(EditorAction::Cancel),
                Key::Ok => self.mapping_text(EditorAction::Commit),
                _ => {}
            }
            return;
        }
        let mut save = None;
        let mut retry = false;
        self.mapping.update(|slot| {
            let Some(state) = slot else {
                return;
            };
            let at = state.focus();
            let action = match key {
                Key::Left | Key::Back => Pick::Back,
                Key::Ok | Key::Right => {
                    let row = if let Some(id) = tapped {
                        state
                            .rows
                            .iter()
                            .find(|r| state.browser.current.id(&r.action) == id)
                    } else {
                        state.rows.get(at)
                    };
                    let Some(row) = row else { return };
                    row.action.clone()
                }
                Key::Menu => return,
                _ => {
                    let delta = match key {
                        Key::Up => -1,
                        Key::PageUp => -7,
                        Key::PageDown => 7,
                        _ => 1,
                    };
                    let next = at
                        .saturating_add_signed(delta)
                        .min(state.rows.len().saturating_sub(1));
                    state.browser.current.focus = state.rows.get(next).map(|r| r.action.clone());
                    return;
                }
            };
            match action {
                Pick::Back => {
                    if state.busy || !state.browser.back() {
                        *slot = None;
                        return;
                    }
                }
                Pick::Retry => retry = true,
                Pick::Set(priority) => {
                    if let View::Priority(subject, target) = &state.browser.current.page {
                        save = Some((subject.clone(), target.clone(), priority));
                        state.busy = true;
                    }
                }
                other => state.browser.activate(other),
            }
            state.rebuild();
        });
        if retry {
            self.open_mappings();
        }
        if let Some((subject, target, priority)) = save {
            let token = self.mapping_version.get_untracked();
            let request = self
                .port()
                .set_mapping(subject.clone(), target.clone(), priority);
            self.tasks().spawn(Box::pin(async move {
                let saved = request.await;
                if !self.owner.is_live() {
                    return;
                }
                if saved {
                    (self.hooks().mappings_changed)();
                }
                let refreshed = if saved
                    && (matches!(target, Target::League(_))
                        || matches!(priority, None | Some(Priority::Ignore))
                        || self.mapping.with_untracked(|slot| {
                            slot.as_ref()
                                .and_then(|state| state.entry(&subject))
                                .is_some_and(|entry| {
                                    entry.rules.iter().any(|rule| {
                                        rule.target == target && rule.priority == Priority::Ignore
                                    })
                                })
                        })) {
                    self.port().mapping_catalog().await
                } else {
                    None
                };
                if !self.owner.is_live() || self.mapping_version.get_untracked() != token {
                    return;
                }
                if !saved {
                    self.notices().notify(StoreNotice::ChangeSaveFailed);
                }
                self.mapping.update(|slot| {
                    let Some(state) = slot else {
                        return;
                    };
                    state.busy = false;
                    if saved {
                        if let Some(mut entries) = refreshed {
                            entries.sort_by(|a, b| {
                                (&a.name, &a.source_name).cmp(&(&b.name, &b.source_name))
                            });
                            state.entries = Rc::new(entries);
                        } else if let Some(entry) = Rc::make_mut(&mut state.entries)
                            .iter_mut()
                            .find(|e| e.subject == subject)
                        {
                            entry.rules.retain(|r| r.target != target);
                            if let Some(priority) = priority {
                                entry.rules.push(Binding {
                                    subject,
                                    target,
                                    priority,
                                });
                            }
                        }
                        state.browser.saved();
                    }
                    state.rebuild();
                });
            }));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stores::fakes::{guide_assign::FakePort, settings as fake};
    #[test]
    fn search_assign_review_and_remove_a_provider_mapping() {
        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
        let (owner, ()) = nsh_core::element::create_root(|| {
            let port = fake::FakeSettingsPort::new(signal(Arc::new(Settings::new())));
            let host = Rc::new(FakePort::default());
            let store = SettingsStore::new(
                port,
                host.clone(),
                host.clone(),
                host.clone(),
                fake::hooks(),
            );
            store.open();
            store.tap_page(
                store
                    .shown_pages()
                    .iter()
                    .position(|p| *p == "sports")
                    .unwrap(),
            );
            store.tap_row(RowId::Key("sports.mappings"));
            host.poll_tasks();
            let tap = |title: &str| {
                let row = store
                    .rows_view()
                    .into_iter()
                    .find(|r| r.title == title)
                    .unwrap_or_else(|| panic!("missing {title}"));
                store.tap_row(row.id.unwrap());
            };
            tap("All channels");
            tap("Search");
            store.editor_action(EditorAction::SetText("city".into()));
            store.editor_action(EditorAction::Commit);
            tap("City TV");
            tap("Add mapping");
            tap("Basketball");
            tap("Fallback");
            host.poll_tasks();
            assert!(
                store
                    .rows_view()
                    .iter()
                    .any(|r| r.title == "Basketball" && r.value == "Fallback")
            );
            tap("Basketball");
            tap("Remove");
            host.poll_tasks();
            assert!(!store.rows_view().iter().any(|r| r.title == "Basketball"));
            store.back();
            assert!(store.rows_view().iter().any(|r| r.title == "City TV"));
        });
        owner.dispose();
    }
}
