//! Sports routing preferences are hints only. They cannot verify an airing.
use super::{LeagueKey, TeamKey, leagues};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Item {
    Channel(String),
    Group(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Subject {
    pub source: i64,
    pub incarnation: String,
    pub item: Item,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Target {
    Team(TeamKey),
    League(LeagueKey),
    Sport(String),
}

impl Target {
    pub fn applies(&self, league: &str, teams: &[TeamKey]) -> bool {
        match self {
            Self::Team(key) => teams.contains(key),
            Self::League(key) => key.0 == league,
            Self::Sport(key) => leagues::league(league)
                .and_then(|l| l.espn)
                .is_some_and(|e| e.sport == key),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Priority {
    Preferred,
    Fallback,
    Ignore,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Binding {
    pub subject: Subject,
    pub target: Target,
    pub priority: Priority,
}

/// A channel override wins over an inherited group rule for the same target.
/// More specific targets take precedence over broader ones.
pub fn priority(rules: &[Binding], league: &str, teams: &[TeamKey]) -> Option<Priority> {
    rules
        .iter()
        .filter(|r| r.target.applies(league, teams))
        .min_by_key(|r| {
            (
                match r.target {
                    Target::Team(_) => 0,
                    Target::League(_) => 1,
                    Target::Sport(_) => 2,
                },
                matches!(r.subject.item, Item::Group(_)),
                match r.priority {
                    Priority::Preferred => 0,
                    Priority::Fallback => 1,
                    Priority::Ignore => 2,
                },
            )
        })
        .map(|r| r.priority)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub subject: Subject,
    pub name: String,
    pub source_name: String,
    pub detected: Option<Target>,
    pub rules: Vec<Binding>,
}
