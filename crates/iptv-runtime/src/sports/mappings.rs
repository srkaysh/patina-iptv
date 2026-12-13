//! Resolve provider identities once per authorized read, before EPG truncation.
use super::*;
use iptv_core::live::Identity;
use iptv_core::sports::mappings::{Binding, Entry, Item, Priority, Subject, Target};

#[derive(Default)]
pub(super) struct FeedPlan {
    pub preferred: BTreeMap<TeamKey, Identity>,
    pub channels: BTreeMap<ChannelRef, Vec<Binding>>,
}

pub(super) fn scan_rank(bindings: &[Binding], active: &HashSet<Target>) -> Option<u8> {
    bindings
        .iter()
        .filter(|r| r.priority != Priority::Ignore && active.contains(&r.target))
        .filter(|r| {
            matches!(r.subject.item, Item::Channel(_))
                || !bindings.iter().any(|other| {
                    matches!(other.subject.item, Item::Channel(_)) && other.target == r.target
                })
        })
        .map(|r| {
            let broad =
                matches!(r.subject.item, Item::Group(_)) && !matches!(r.target, Target::Team(_));
            1 + 2 * u8::from(broad) + u8::from(r.priority == Priority::Fallback)
        })
        .min()
}

impl Runtime {
    /// Visible lineup for Settings. No programme scan or Sports subscription required.
    pub async fn sports_mapping_catalog(&self) -> InspectionResult<Vec<Entry>> {
        let snapshot = self.parental_snapshot();
        let access = crate::inspection::inspection_access(&snapshot);
        let services = self.services();
        let reading = access.clone();
        let entries = services
            .read(move |store| {
                store.inspection_with_access(reading, |store| {
                    let rules = store.sports_mappings()?;
                    let index = Index::new(&rules);
                    store.sports_mapping_catalog(|group, station, id, channel| {
                        if let Some((key, incarnation, groups)) = channel {
                            let bindings = index.resolve(key, incarnation, groups);
                            broadcasters::mapped_team_hint(group, station, id, &bindings)
                                .filter(team_enabled)
                                .map(Target::Team)
                        } else {
                            group
                                .and_then(broadcasters::group_league)
                                .filter(|key| league_enabled(key))
                                .map(|key| Target::League(LeagueKey(key.into())))
                        }
                    })
                })
            })
            .await
            .map_err(|_| InspectionError::Storage)?;
        if !services.is_current() {
            return Err(InspectionError::OwnerClosed);
        }
        let current = crate::inspection::inspection_access(&snapshot);
        if !snapshot.policy_current()
            || (access.unrestricted && !current.unrestricted)
            || !snapshot.inspection_current(&access.grants)
        {
            return Err(InspectionError::PermissionDenied);
        }
        Ok(entries)
    }

    /// Save one assignment without replacing unrelated preference edits.
    pub async fn set_sports_mapping(
        &self,
        subject: Subject,
        target: Target,
        priority: Option<Priority>,
    ) -> Result<bool, Error> {
        let snapshot = self.parental_snapshot();
        Ok(self
            .services()
            .call(move |store| {
                if !snapshot.policy_current() {
                    return Ok(false);
                }
                store.set_sports_mapping(
                    subject,
                    target,
                    priority,
                    crate::inspection::inspection_access(&snapshot),
                )
            })
            .await?)
    }
}

pub(super) struct Index<'a> {
    groups: HashMap<(i64, &'a str, &'a str), Vec<&'a Binding>>,
    channels: HashMap<(i64, &'a str, &'a str), Vec<&'a Binding>>,
}

impl<'a> Index<'a> {
    pub fn new(rules: &'a [Binding]) -> Self {
        let mut index = Self {
            groups: HashMap::new(),
            channels: HashMap::new(),
        };
        for rule in rules {
            let subject = &rule.subject;
            let (map, id) = match &subject.item {
                Item::Channel(id) => (&mut index.channels, id),
                Item::Group(id) => (&mut index.groups, id),
            };
            map.entry((subject.source, &subject.incarnation, id))
                .or_default()
                .push(rule);
        }
        index
    }

    pub fn resolve(&self, key: &ChannelRef, incarnation: &str, groups: &[String]) -> Vec<Binding> {
        let source = key.source.0;
        self.channels
            .get(&(source, incarnation, key.content.as_str()))
            .into_iter()
            .chain(
                groups
                    .iter()
                    .filter_map(|id| self.groups.get(&(source, incarnation, id.as_str()))),
            )
            .flatten()
            .map(|rule| (*rule).clone())
            .collect()
    }
}
