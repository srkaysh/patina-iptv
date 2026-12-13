//! Identity-based navigation for provider mappings. Search state belongs to each list.
use iptv_core::sports::mappings::{Priority, Subject, Target};
use std::hash::{DefaultHasher, Hash, Hasher};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Filter {
    Review,
    Groups,
    Channels,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Page {
    Home,
    List(Filter),
    Item(Subject),
    Targets(Subject),
    Priority(Subject, Target),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Action {
    Open(Page),
    Back,
    Search,
    Clear,
    Next,
    Previous,
    Retry,
    Set(Option<Priority>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Position {
    pub page: Page,
    pub query: String,
    pub offset: usize,
    pub focus: Option<Action>,
}

impl Position {
    pub fn id(&self, action: &Action) -> u64 {
        let mut hash = DefaultHasher::new();
        (&self.page, self.offset, &self.query, action).hash(&mut hash);
        hash.finish()
    }
    fn new(page: Page) -> Self {
        Self {
            page,
            query: String::new(),
            offset: 0,
            focus: None,
        }
    }
}

pub const LIMIT: usize = 40;

#[derive(Clone, PartialEq)]
pub struct Browser {
    pub current: Position,
    history: Vec<Position>,
    pub text: Option<String>,
}

impl Default for Browser {
    fn default() -> Self {
        Self {
            current: Position::new(Page::Home),
            history: vec![],
            text: None,
        }
    }
}

impl Browser {
    pub fn back(&mut self) -> bool {
        if self.text.take().is_some() {
            return true;
        }
        let Some(previous) = self.history.pop() else {
            return false;
        };
        self.current = previous;
        true
    }

    pub fn activate(&mut self, action: Action) {
        match action {
            Action::Open(page) => {
                self.current.focus = Some(Action::Open(page.clone()));
                self.history
                    .push(std::mem::replace(&mut self.current, Position::new(page)));
            }
            Action::Search => self.text = Some(self.current.query.clone()),
            Action::Clear => self.filter(String::new()),
            Action::Next | Action::Previous => {
                self.current.offset = if action == Action::Next {
                    self.current.offset + LIMIT
                } else {
                    self.current.offset.saturating_sub(LIMIT)
                };
                self.current.focus = None;
            }
            _ => {}
        }
    }

    pub fn filter(&mut self, query: String) {
        self.current.query = query.trim().to_owned();
        self.current.offset = 0;
        self.current.focus = None;
        self.text = None;
    }

    pub fn saved(&mut self) {
        self.back();
        if matches!(self.current.page, Page::Targets(_)) {
            self.back();
        }
    }
}
