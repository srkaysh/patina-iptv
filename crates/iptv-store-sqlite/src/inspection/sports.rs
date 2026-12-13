//! Bounded, coherent sports evidence reads over the effective guide.
use super::{Result, digest, scope};
use crate::epg::{PROGRAM_EXPLICIT_END, PROGRAM_OVERLAP_TRIMMED, program_broadcast};
use crate::{Store, StoreError};
use iptv_core::sports::mappings::{Binding as Mapping, Entry, Item, Priority, Subject, Target};
use iptv_epg::FeedId;
use iptv_library::SourceId;
use iptv_library::inspection::{
    CandidateRef, ChannelRef, InspectionError, Query, SportsAiring, SportsChannel,
    SportsDescriptionInput, SportsDismissal, SportsEvidence, SportsPreference, TimeWindow,
};
use iptv_providers::ContentId;
use rusqlite::{OptionalExtension, params, params_from_iter, types::Value};
use std::collections::BTreeMap;

const MAX_CHANNELS: usize = 12_000;
const MAX_AIRINGS: usize = 18_000;
const MAX_CHANNEL_PROGRAMS: usize = 4_096;
const MAX_TITLE: usize = 512;
const MAX_DESCRIPTION_BYTES: usize = 1024;
/// One day lets a regular daily guide refresh replace evidence before it expires.
pub const GUIDE_FRESH_SECONDS: i64 = 36 * 3_600;
const MAX_PREFERENCES: u32 = 256;

struct SelectedChannel {
    groups: Vec<String>,
    key: ChannelRef,
    name: String,
    station_name: Option<String>,
    epg_id: Option<String>,
    epg_name: Option<String>,
    group_name: Option<String>,
}

impl Store {
    /// Reads Sports candidates with bounded descriptions in one database snapshot.
    pub fn sports_evidence(
        &self,
        query: &Query,
        window: TimeWindow,
        now: i64,
        channel: Option<&ChannelRef>,
        retain: impl Fn(&str, &str, Option<&str>, i64) -> bool,
    ) -> Result<SportsEvidence> {
        self.sports_evidence_with_descriptions(
            query,
            window,
            now,
            channel,
            |_| true,
            |title, _, category, description, start| retain(title, category, description, start),
        )
    }

    /// Reads Sports candidates in one database snapshot on the analysis lane.
    /// `wants_description` selects listings that need a description lookup.
    /// The start passed to both predicates includes the effective guide offset.
    pub fn sports_evidence_with_descriptions(
        &self,
        query: &Query,
        window: TimeWindow,
        now: i64,
        channel: Option<&ChannelRef>,
        wants_description: impl Fn(&SportsDescriptionInput<'_>) -> bool,
        retain: impl Fn(&str, Option<&str>, &str, Option<&str>, i64) -> bool,
    ) -> Result<SportsEvidence> {
        self.sports_evidence_and_listings(
            query,
            window,
            now,
            channel,
            (wants_description, retain, |_, _| false),
        )
        .map(|read| read.map(|(evidence, _)| evidence))
    }

    /// Reads matchup evidence and supplemental guide-only listings in one scan.
    /// Each collection has its own cap. Supplemental listings cannot consume
    /// the matchup quota or determine guide coverage.
    pub fn sports_evidence_and_listings(
        &self,
        query: &Query,
        window: TimeWindow,
        now: i64,
        channel: Option<&ChannelRef>,
        filters: (
            impl Fn(&SportsDescriptionInput<'_>) -> bool,
            impl Fn(&str, Option<&str>, &str, Option<&str>, i64) -> bool,
            impl Fn(&str, &str) -> bool,
        ),
    ) -> Result<(SportsEvidence, Vec<SportsAiring>)> {
        self.sports_evidence_by_priority(
            query,
            window,
            now,
            channel,
            filters,
            (|_, _, _, _, _, _| 0, || true, || true),
        )
    }

    /// Lower priority numbers are read first across eligible sources. Stopping between
    /// channels preserves completed evidence but never certifies full coverage.
    pub fn sports_evidence_by_priority(
        &self,
        query: &Query,
        window: TimeWindow,
        now: i64,
        channel: Option<&ChannelRef>,
        (wants_description, retain, supplement): (
            impl Fn(&SportsDescriptionInput<'_>) -> bool,
            impl Fn(&str, Option<&str>, &str, Option<&str>, i64) -> bool,
            impl Fn(&str, &str) -> bool,
        ),
        (mut priority, keep_scanning, keep_reading): (
            impl FnMut(&ChannelRef, &str, &[String], Option<&str>, Option<&str>, Option<&str>) -> u8,
            impl Fn() -> bool,
            impl Fn() -> bool,
        ),
    ) -> Result<(SportsEvidence, Vec<SportsAiring>)> {
        if !window.valid()
            || !query.text.is_empty()
            || query.cursor.is_some()
            || query.include_hidden
        {
            return Ok(Err(InspectionError::InvalidRequest));
        }
        // Retained history before the window cannot affect these listings,
        // except for the last programme that starts at or before its edge.
        let program_query = format!(
            "SELECT p.start, p.stop, substr(p.title,1,?6), substr(p.category,1,?6),
                    p.flags, length(p.title), p.channel_id,
                    CASE WHEN length(CAST(p.sub_title AS BLOB))<=?6 THEN p.sub_title END,
                    COALESCE(length(CAST(p.sub_title AS BLOB)), 0)>?6
             FROM epg_bindings b JOIN epg_programs p ON p.channel_id=b.epg_channel_id
             WHERE b.source_id=?1 AND b.channel_key=?4 AND p.stop>?2 AND p.start<?3
               AND {}
             ORDER BY p.start LIMIT ?5",
            crate::epg_window::seek("b.epg_channel_id")
        );
        self.read_snapshot(|store| {
            let mut ids = match scope(store, query)? {
                Ok(value) => value,
                Err(error) => return Ok(Err(error)),
            };
            if let Some(channel) = channel {
                if !ids.contains(&channel.source) {
                    return Ok(Err(InspectionError::InvalidRequest));
                }
                ids.retain(|source| *source == channel.source);
            }
            let mut output = SportsEvidence {
                airings: Vec::new(),
                channels: Vec::new(),
                complete: true,
                stale: false,
                follows: if channel.is_none() {
                    store.sports_follows()?
                } else {
                    Vec::new()
                },
            };
            let mut additional_listings = Vec::new();
            let mut retained = 0;
            let mut eligible = false;
            let mut batches = BTreeMap::new();
            for (position, source) in ids.into_iter().enumerate() {
                let blocks = store.guide_blocks(source)?;
                let incarnation = store.source_incarnation(source)?;
                // Stream the eligible metadata before the program read. Retain at most
                // MAX_CHANNELS, allowing a later preferred feed to evict a lower rank.
                if !store.sports_channels(source, channel, &keep_scanning, |row| {
                    if blocks.channel(row.key.content.as_str())
                        != iptv_core::organization::Block::None
                    {
                        return;
                    }
                    let rank = priority(
                        &row.key,
                        &incarnation,
                        &row.groups,
                        row.group_name.as_deref(),
                        row.station_name.as_deref(),
                        row.epg_id.as_deref(),
                    );
                    batches
                        .entry((rank, position, source))
                        .or_insert_with(Vec::new)
                        .push(row);
                    if retained < MAX_CHANNELS {
                        retained += 1;
                    } else {
                        output.complete = false;
                        if let Some(mut last) = batches.last_entry() {
                            last.get_mut().pop();
                            if last.get().is_empty() {
                                last.remove();
                            }
                        }
                    }
                })? {
                    output.complete = false;
                    break;
                }
            }
            'batches: for ((_, _, source), selected) in batches {
                let (source_name, incarnation): (String, String) = store.conn.query_row(
                    "SELECT s.name, r.incarnation FROM sources s
                     JOIN guide_revisions r ON r.source_id=s.id WHERE s.id=?1",
                    [source.0],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )?;
                let mut builder = Collect {
                    store,
                    window,
                    now,
                    source,
                    incarnation,
                    source_name,
                    feeds: BTreeMap::new(),
                    output: &mut output,
                    wants_description: &wants_description,
                    retain: &retain,
                    supplement: &supplement,
                    additional_listings: &mut additional_listings,
                    program_query: &program_query,
                    eligible: &mut eligible,
                };
                for selected in selected {
                    if builder.output.airings.len() == MAX_AIRINGS || !keep_reading() {
                        builder.output.complete = false;
                        break 'batches;
                    }
                    builder.channel(selected)?;
                }
            }
            output.complete &= eligible;
            Ok(Ok((output, additional_listings)))
        })
    }

    fn sports_description_at(&self, channel: i64, start: i64) -> crate::Result<Option<String>> {
        Ok(self
            .conn
            .prepare_cached(
                "SELECT description FROM epg_descriptions
                 WHERE channel_id=?1 AND start=?2 AND length(CAST(description AS BLOB))<=?3",
            )?
            .query_row(
                params![channel, start, MAX_DESCRIPTION_BYTES as i64],
                |row| row.get(0),
            )
            .optional()?)
    }

    fn sports_channels(
        &self,
        source: SourceId,
        channel: Option<&ChannelRef>,
        keep_scanning: impl Fn() -> bool,
        mut visit: impl FnMut(SelectedChannel),
    ) -> crate::Result<bool> {
        let mut args = vec![
            Value::Integer(source.0),
            Value::Text(
                channel
                    .map_or("", |channel| channel.content.as_str())
                    .to_owned(),
            ),
        ];
        let allowed = self.inspection_live_filter("ch", "o", &mut args);
        let requested = if channel.is_some() {
            "ch.id=?2"
        } else {
            "?2=''"
        };
        let mut statement = self.conn.prepare_cached(&format!(
            "SELECT ch.id, substr(COALESCE(o.custom_name, ch.name), 1, 512),
                    CASE WHEN length(ch.name)<=512 THEN ch.name END,
                    CASE WHEN length(ch.epg_id)<=512 THEN ch.epg_id END,
                    CASE WHEN length(ch.epg_name)<=512 THEN ch.epg_name END,
                    CASE WHEN length(g.name)<=128 THEN g.name END, ch.group_ids
             FROM channels ch LEFT JOIN channel_overlays o
                  ON o.source_id=ch.source_id AND o.channel_id=ch.id
             LEFT JOIN groups g ON g.source_id=ch.source_id
                  AND g.id=CASE WHEN json_array_length(ch.group_ids)=1
                                THEN json_extract(ch.group_ids,'$[0]') END
             WHERE ch.source_id=?1 AND {requested}
                   AND COALESCE(o.hidden,0)=0 AND ({allowed})
             ORDER BY ch.id"
        ))?;
        let rows = statement.query_map(params_from_iter(args), |row| {
            Ok(SelectedChannel {
                key: ChannelRef {
                    source,
                    content: ContentId::from_stored(row.get::<_, String>(0)?),
                },
                name: row.get(1)?,
                station_name: row.get(2)?,
                epg_id: row.get(3)?,
                epg_name: row.get(4)?,
                group_name: row.get(5)?,
                groups: serde_json::from_str(&row.get::<_, String>(6)?).map_err(|err| {
                    rusqlite::Error::FromSqlConversionFailure(
                        6,
                        rusqlite::types::Type::Text,
                        Box::new(err),
                    )
                })?,
            })
        })?;
        for row in rows {
            if !keep_scanning() {
                return Ok(false);
            }
            visit(row?);
        }
        Ok(true)
    }

    /// Only the provider-local IDs are saved. Labels are always read from the current lineup.
    pub fn sports_mappings(&self) -> crate::Result<Vec<Mapping>> {
        let value: Option<String> = self
            .conn
            .query_row(
                "SELECT value FROM store_meta WHERE key='sports_mappings'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        Ok(value
            .map(|s| serde_json::from_str(&s))
            .transpose()?
            .unwrap_or_default())
    }

    /// Enumerate enabled, visible, unblocked live channels independently of the timed EPG read.
    pub fn sports_mapping_catalog(
        &self,
        hint: impl Fn(
            Option<&str>,
            Option<&str>,
            Option<&str>,
            Option<(&ChannelRef, &str, &[String])>,
        ) -> Option<Target>,
    ) -> crate::Result<Vec<Entry>> {
        self.read_snapshot(|store| {
            let mut assignments = std::collections::HashMap::<Subject, Vec<Mapping>>::new();
            for rule in store.sports_mappings()? {
                assignments
                    .entry(rule.subject.clone())
                    .or_default()
                    .push(rule);
            }
            // The team picker predates provider groups. Expose its pins in
            // the same editor, without copying them into a second store.
            for (team, channel) in store.sports_browse_preferences()?.team_channels {
                let subject = Subject {
                    source: channel.source,
                    incarnation: channel.incarnation,
                    item: Item::Channel(channel.channel),
                };
                let target = Target::Team(team);
                let entries = assignments.entry(subject.clone()).or_default();
                if !entries.iter().any(|r| r.target == target) {
                    entries.push(Mapping {
                        subject,
                        target,
                        priority: Priority::Preferred,
                    });
                }
            }
            let mut entries = Vec::new();
            for source in store.sources()? {
                if !store.source_policy(source.id)?.enabled {
                    continue;
                }
                let blocks = store.guide_blocks(source.id)?;
                let incarnation = store.source_incarnation(source.id)?;
                let mut members = std::collections::HashSet::new();
                let mut add = |item, name, detected| {
                    let subject = Subject {
                        source: source.id.0,
                        incarnation: incarnation.clone(),
                        item,
                    };
                    let rules = assignments.remove(&subject).unwrap_or_default();
                    entries.push(Entry {
                        subject,
                        name,
                        source_name: source.name.clone(),
                        detected,
                        rules,
                    });
                };
                store.sports_channels(
                    source.id,
                    None,
                    || true,
                    |row| {
                        if blocks.channel(row.key.content.as_str())
                            != iptv_core::organization::Block::None
                        {
                            return;
                        }

                        let detected = hint(
                            row.group_name.as_deref(),
                            row.station_name.as_deref(),
                            row.epg_id.as_deref(),
                            Some((&row.key, &incarnation, &row.groups)),
                        );
                        members.extend(row.groups);
                        add(
                            Item::Channel(row.key.content.to_string()),
                            row.name,
                            detected,
                        );
                    },
                )?;
                for group in store.library_groups(source.id)? {
                    let id = group.group.id.as_str();
                    if !group.hidden && members.contains(id) && !blocks.groups.contains(id) {
                        add(
                            Item::Group(id.to_owned()),
                            group.name,
                            hint(Some(&group.group.name), None, None, None),
                        );
                    }
                }
            }
            Ok(entries)
        })
    }

    fn mapping_subject_available(&self, subject: &Subject) -> crate::Result<bool> {
        let source = SourceId(subject.source);
        if self.source(source)?.is_none()
            || !self.source_policy(source)?.enabled
            || self.source_incarnation(source)? != subject.incarnation
        {
            return Ok(false);
        }
        let (id,condition)=match &subject.item {
            Item::Channel(id)=>(id,"ch.id=?2"),
            Item::Group(id)=>(id,"EXISTS(SELECT 1 FROM channel_groups m
                JOIN groups g ON g.source_id=m.source_id AND g.id=m.group_id
                LEFT JOIN group_overlays go ON go.source_id=m.source_id AND go.group_id=m.group_id
                WHERE m.source_id=ch.source_id AND m.channel_id=ch.id AND m.group_id=?2 AND COALESCE(go.hidden,0)=0)"),
        };
        let mut args = vec![Value::Integer(source.0), Value::Text(id.clone())];
        let allowed = self.inspection_live_filter("ch", "o", &mut args);
        let blocks = self.guide_blocks(source)?;
        let mut query = self.conn.prepare_cached(&format!(
            "SELECT ch.id FROM channels ch
            LEFT JOIN channel_overlays o ON o.source_id=ch.source_id AND o.channel_id=ch.id
            WHERE ch.source_id=?1 AND {condition} AND COALESCE(o.hidden,0)=0 AND ({allowed})"
        ))?;
        let mut rows = query.query(params_from_iter(args))?;
        while let Some(row) = rows.next()? {
            if blocks.channel(&row.get::<_, String>(0)?) == iptv_core::organization::Block::None {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Revalidate membership on the writer lane. Edits to other subjects and targets survive.
    pub fn set_sports_mapping(
        &mut self,
        subject: Subject,
        target: Target,
        priority: Option<Priority>,
        access: crate::InspectionAccess,
    ) -> crate::Result<bool> {
        if !self
            .inspection_with_access(access, |store| store.mapping_subject_available(&subject))?
        {
            return Ok(false);
        }
        let mut rules = self.sports_mappings()?;
        rules.retain(|r| r.subject != subject || r.target != target);
        let mut preferences = self.sports_browse_preferences()?;
        // An explicit edit replaces a pin for this exact provider and channel only.
        let unpin = if let (Item::Channel(id), Target::Team(team)) = (&subject.item, &target)
            && preferences.team_channels.get(team).is_some_and(|pin| {
                pin.source == subject.source
                    && pin.incarnation == subject.incarnation
                    && pin.channel == *id
            }) {
            preferences.team_channels.remove(team);
            true
        } else {
            false
        };
        if let Some(priority) = priority {
            rules.push(Mapping {
                subject,
                target,
                priority,
            });
        }
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT OR REPLACE INTO store_meta(key,value) VALUES('sports_mappings',?1)",
            [serde_json::to_string(&rules)?],
        )?;
        if unpin {
            tx.execute("INSERT OR REPLACE INTO store_meta(key,value) VALUES('sports_browse_preferences',?1)",[serde_json::to_string(&preferences)?])?;
        }
        tx.commit()?;
        Ok(true)
    }

    /// Reads the profile's Sports organization preferences.
    pub fn sports_browse_preferences(&self) -> crate::Result<iptv_core::sports::BrowsePreferences> {
        use iptv_core::sports::{BrowsePreferences, TeamKey};
        use std::collections::BTreeSet;
        let json: Option<String> = self
            .conn
            .query_row(
                "SELECT value FROM store_meta WHERE key='sports_browse_preferences'",
                [],
                |row| row.get(0),
            )
            .optional()?;
        let mut preferences: BrowsePreferences = json
            .map(|value| serde_json::from_str(&value))
            .transpose()?
            .unwrap_or_default();
        let mut seen = BTreeSet::new();
        preferences.team_order = preferences
            .team_order
            .into_iter()
            .map(TeamKey::into_canonical)
            .filter(|team| seen.insert(team.clone()))
            .collect();
        preferences.team_channels = preferences
            .team_channels
            .into_iter()
            .map(|(team, channel)| (team.into_canonical(), channel))
            .collect();
        preferences.hidden_teams = preferences
            .hidden_teams
            .into_iter()
            .map(|(team, label)| (team.into_canonical(), label))
            .collect();
        Ok(preferences)
    }

    /// Replaces the Sports organization preferences in one write.
    pub fn save_sports_browse_preferences(
        &mut self,
        preferences: &iptv_core::sports::BrowsePreferences,
    ) -> crate::Result<()> {
        let mut rules = self.sports_mappings()?;
        let original = rules.len();
        rules.retain(|r| {
            let (Item::Channel(id), Target::Team(team)) = (&r.subject.item, &r.target) else {
                return true;
            };
            !preferences.team_channels.get(team).is_some_and(|pin| {
                pin.channel == *id
                    && pin.source == r.subject.source
                    && pin.incarnation == r.subject.incarnation
            })
        });
        let tx = self.conn.transaction()?;
        if rules.len() != original {
            tx.execute(
                "INSERT OR REPLACE INTO store_meta(key,value) VALUES('sports_mappings',?1)",
                [serde_json::to_string(&rules)?],
            )?;
        }
        tx.execute(
            "INSERT OR REPLACE INTO store_meta(key,value) VALUES('sports_browse_preferences',?1)",
            [serde_json::to_string(preferences)?],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn sports_follows(&self) -> crate::Result<Vec<SportsPreference>> {
        let mut statement = self.conn.prepare_cached(
            "SELECT kind, follow_key FROM sports_follows ORDER BY kind, follow_key LIMIT ?1",
        )?;
        let rows = statement.query_map([MAX_PREFERENCES], |row| {
            let key = row.get(1)?;
            Ok(if row.get_ref(0)?.as_str()? == "league" {
                SportsPreference::League(key)
            } else {
                SportsPreference::Team(iptv_core::sports::TeamKey(key).into_canonical().0)
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Inserts or deletes one durable follow on the writer lane.
    pub fn set_sports_follow(
        &mut self,
        follow: &SportsPreference,
        enabled: bool,
    ) -> crate::Result<Vec<SportsPreference>> {
        let (kind, key) = match follow {
            SportsPreference::League(key) => ("league", key.clone()),
            SportsPreference::Team(key) => (
                "team",
                iptv_core::sports::TeamKey(key.clone()).into_canonical().0,
            ),
        };
        let legacy_team = (kind == "team")
            .then(|| iptv_core::sports::TeamKey(key.clone()).legacy_college_football())
            .flatten();
        if key.is_empty()
            || key.len() > 160
            || key
                .bytes()
                .any(|byte| !byte.is_ascii_alphanumeric() && !b"-:_.".contains(&byte))
        {
            return Err(StoreError::InvalidData("invalid sports follow key".into()));
        }
        let tx = self.conn.transaction()?;
        if let Some(legacy) = legacy_team {
            tx.execute(
                "DELETE FROM sports_follows WHERE kind='team' AND follow_key=?1",
                [legacy],
            )?;
        }
        if enabled {
            let count: u32 =
                tx.query_row("SELECT COUNT(*) FROM sports_follows", [], |row| row.get(0))?;
            if count >= MAX_PREFERENCES
                && !tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM sports_follows WHERE kind=?1 AND follow_key=?2)",
                    params![kind, key],
                    |row| row.get::<_, bool>(0),
                )?
            {
                return Err(StoreError::InvalidData("too many sports follows".into()));
            }
            tx.execute(
                "INSERT OR IGNORE INTO sports_follows VALUES (?1,?2)",
                params![kind, key],
            )?;
        } else {
            tx.execute(
                "DELETE FROM sports_follows WHERE kind=?1 AND follow_key=?2",
                params![kind, key],
            )?;
        }
        tx.commit()?;
        self.sports_follows()
    }

    pub fn sports_dismissed(&self, dismissal: &SportsDismissal) -> crate::Result<bool> {
        Ok(self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sports_dismissals WHERE source_id=?1 AND source_incarnation=?2
                            AND event_key=?3 AND channel_id=?4 AND airing_revision=?5)",
            params![dismissal.channel.source.0, dismissal.source_incarnation, dismissal.event,
                dismissal.channel.content.as_str(), dismissal.revision],
            |row| row.get(0),
        )?)
    }

    /// Records a correction only if its original source still exists unchanged.
    pub fn dismiss_sports_airing(&mut self, dismissal: &SportsDismissal) -> crate::Result<bool> {
        let source = dismissal.channel.source;
        let policy = match self.source_policy(source) {
            Ok(policy) => policy,
            Err(StoreError::SourceNotFound(_)) => return Ok(false),
            Err(error) => return Err(error),
        };
        if !policy.enabled || self.source_incarnation(source)? != dismissal.source_incarnation {
            return Ok(false);
        }
        let now = self.now();
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT OR IGNORE INTO sports_dismissals VALUES (?1,?2,?3,?4,?5)",
            params![
                dismissal.channel.source.0,
                dismissal.source_incarnation,
                dismissal.event,
                dismissal.channel.content.as_str(),
                dismissal.revision
            ],
        )?;
        tx.execute(
            "INSERT OR IGNORE INTO store_meta (key,value) VALUES (?1,?2)",
            params![format!("sports.event.{}", dismissal.event), now],
        )?;
        tx.commit()?;
        Ok(true)
    }
}

type FeedEvidence = (Option<String>, Option<i64>);
type AiringFilter<'a> = dyn Fn(&str, Option<&str>, &str, Option<&str>, i64) -> bool + 'a;
type DescriptionFilter<'a> = dyn Fn(&SportsDescriptionInput<'_>) -> bool + 'a;
struct Collect<'a> {
    store: &'a Store,
    window: TimeWindow,
    now: i64,
    source: SourceId,
    incarnation: String,
    source_name: String,
    feeds: BTreeMap<FeedId, FeedEvidence>,
    output: &'a mut SportsEvidence,
    wants_description: &'a DescriptionFilter<'a>,
    retain: &'a AiringFilter<'a>,
    supplement: &'a dyn Fn(&str, &str) -> bool,
    additional_listings: &'a mut Vec<SportsAiring>,
    program_query: &'a str,
    eligible: &'a mut bool,
}

struct Binding {
    candidate: CandidateRef,
    verified: bool,
    fresh_until: Option<i64>,
}

impl Collect<'_> {
    fn binding(&mut self, selected: &SelectedChannel) -> crate::Result<Option<Binding>> {
        use iptv_epg::{ChannelKey, MatchKind};
        let content = selected.key.content.as_str();
        let Some((feed, epg_channel, kind)) = self
            .store
            .epg_binding(self.source, &ChannelKey::new(content))?
        else {
            return Ok(None);
        };
        let feed_evidence = match self.feeds.entry(feed) {
            std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::btree_map::Entry::Vacant(entry) => {
                let incarnation = self
                    .store
                    .inspection_stored_feed_incarnation(self.source, feed)?;
                let freshest = self.store.conn.query_row(
                    "SELECT f.fetched_at, p.advanced_at, r.error_kind IS NOT NULL
                            OR g.last_error_kind IS NOT NULL
                     FROM epg_feeds f JOIN epg_guides g ON g.source_id=f.source_id
                     JOIN sports_guide_progress p ON p.source_id=f.source_id AND p.feed_id=f.feed_id
                     JOIN epg_feed_results r ON r.source_id=f.source_id AND r.feed_id=f.feed_id
                     WHERE f.source_id=?1 AND f.feed_id=?2 AND p.incarnation=?3 AND g.replaced_at IS NOT NULL",
                    params![self.source.0, feed.0, incarnation],
                    |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?, row.get::<_, bool>(2)?)),
                );
                let fresh_until = freshest
                    .optional()?
                    .and_then(|(fetched, advanced, failed)| {
                        if fetched > self.now || advanced > self.now {
                            return None;
                        }
                        if failed {
                            Some(self.now)
                        } else {
                            fetched.min(advanced).checked_add(GUIDE_FRESH_SECONDS)
                        }
                    });
                entry.insert((incarnation, fresh_until))
            }
        };
        let Some(incarnation) = &feed_evidence.0 else {
            self.output.stale = true;
            return Ok(None);
        };
        // Alternate feeds only need an accepted, fresh station namespace here.
        // A feed with no matching playlist stations may have no bound programs.
        let mut station = self.store.conn.prepare_cached(
            "SELECT o.epg_mode, o.epg_mode='xmltv' AND o.epg_source=?3 AND o.epg_channel=?4,
                    o.epg_channel=?4 AND (NULLIF(o.epg_source,'') IS NULL OR o.epg_source=?3),
                    c.epg_id=?4 AND NOT EXISTS (
                        SELECT 1 FROM guide_sources g
                        LEFT JOIN epg_feed_results r ON r.source_id=g.source_id AND r.feed_id=g.feed_id
                        LEFT JOIN epg_feeds f ON f.source_id=g.source_id AND f.feed_id=g.feed_id
                        LEFT JOIN guide_feed_incarnations i ON i.source_id=g.source_id AND i.feed_id=g.feed_id
                        LEFT JOIN store_meta m ON m.key='inspection.feed.' || g.source_id || '.' || g.feed_id
                        WHERE g.source_id=c.source_id AND g.feed_id<>?3 AND g.enabled=1
                          AND (r.feed_id IS NULL OR r.error_kind IS NOT NULL
                            OR f.feed_id IS NULL OR f.url<>g.url OR f.shift_minutes<>g.shift_minutes
                            OR m.value IS NULL OR m.value IS NOT i.incarnation
                            OR f.fetched_at<=?5 OR f.fetched_at>?6
                            OR EXISTS (
                                SELECT 1 FROM epg_feed_channels listed WHERE listed.source_id=g.source_id
                                  AND listed.feed_id=g.feed_id AND listed.epg_channel=?4
                            ))
                    )
             FROM channels c LEFT JOIN channel_overlays o ON o.source_id=c.source_id AND o.channel_id=c.id
             WHERE c.source_id=?1 AND c.id=?2",
        )?;
        let oldest = self.now.saturating_sub(GUIDE_FRESH_SECONDS);
        let current = station.query_row(
            params![
                self.source.0,
                content,
                feed.0,
                epg_channel,
                oldest,
                self.now
            ],
            |row| {
                Ok((
                    row.get::<_, Option<String>>(0)?,
                    row.get::<_, Option<bool>>(1)?,
                    row.get::<_, Option<bool>>(2)?,
                    row.get::<_, Option<bool>>(3)?,
                ))
            },
        )?;
        // An explicit no-guide decision applies even while the stored binding is
        // being replaced. A reviewed feed selection can resolve an ambiguity.
        let (mode, explicit_binding, manual_station, unique_exact_id) = current;
        if mode.as_deref() == Some("none")
            || mode.as_deref() == Some("xmltv")
                && (kind != MatchKind::Override || manual_station != Some(true))
        {
            return Ok(None);
        }
        let verified = match kind {
            MatchKind::Override => explicit_binding.unwrap_or(false),
            MatchKind::TvgId => mode.is_none() && unique_exact_id.unwrap_or(false),
            MatchKind::Name => false,
        };
        Ok(Some(Binding {
            candidate: CandidateRef {
                source: self.source,
                feed,
                incarnation: incarnation.clone(),
                epg_channel,
            },
            verified,
            fresh_until: feed_evidence.1,
        }))
    }

    fn channel(&mut self, selected: SelectedChannel) -> crate::Result<()> {
        *self.eligible = true;
        let mut occupied = Vec::new();
        let unlisted = self.collect_airings(&selected, &mut occupied)?;
        self.output.channels.push(SportsChannel {
            key: selected.key,
            source_incarnation: self.incarnation.clone(),
            source_name: self.source_name.clone(),
            name: selected.name,
            station_name: selected.station_name,
            epg_id: selected.epg_id,
            epg_name: selected.epg_name,
            group_name: selected.group_name,
            occupied,
            unlisted,
        });
        Ok(())
    }

    fn collect_airings(
        &mut self,
        selected: &SelectedChannel,
        occupied: &mut Vec<TimeWindow>,
    ) -> crate::Result<bool> {
        let Some(binding) = self.binding(selected)? else {
            self.output.complete = false;
            return Ok(true);
        };
        let fresh = binding
            .fresh_until
            .is_some_and(|fresh_until| fresh_until > self.now);
        self.output.stale |= !fresh;
        self.output.complete &= fresh && binding.verified;
        let offset = self
            .store
            .channel_guide_offset_seconds(self.source, selected.key.content.as_str())?;
        let mut statement = self.store.conn.prepare_cached(self.program_query)?;
        let mut rows = statement.query(params![
            self.source.0,
            self.window.from.saturating_sub(offset),
            self.window.to.saturating_sub(offset),
            selected.key.content.as_str(),
            MAX_CHANNEL_PROGRAMS as i64 + 1,
            MAX_TITLE as i64,
        ])?;
        let mut cursor = self.window.from;
        let mut listed = false;
        // Inspect ordinary programs for continuous coverage. Only matching
        // Sports candidates count against the shared retained-airing limit.
        for position in 0..=MAX_CHANNEL_PROGRAMS {
            let Some(row) = rows.next()? else {
                break;
            };
            if position == MAX_CHANNEL_PROGRAMS || self.output.airings.len() == MAX_AIRINGS {
                self.output.complete = false;
                occupied.push(self.window);
                return Ok(false);
            }
            let start: i64 = row.get(0)?;
            let from = start.saturating_add(offset);
            let to = row.get::<_, i64>(1)?.saturating_add(offset);
            let title: String = row.get(2)?;
            let category = row.get::<_, Option<String>>(3)?.unwrap_or_default();
            let flags = row.get::<_, i64>(4)?;
            let explicit_end = flags & PROGRAM_EXPLICIT_END != 0;
            let broadcast = program_broadcast(flags);
            let length = row.get::<_, i64>(5)?;
            let oversized_subtitle = row.get::<_, bool>(8)?;
            let sub_title: Option<String> = row.get(7)?;
            let sub_title = sub_title.filter(|value| !value.trim().is_empty());
            // A team hint must not replace a scheduled program, even when the
            // sports filter drops it. Keep only bounded, merged time ranges.
            if oversized_subtitle
                || length > MAX_TITLE as i64
                || broadcast == iptv_epg::Broadcast::PreviouslyShown
                || sub_title.is_some()
                || title.trim().eq_ignore_ascii_case("off air")
                || usable_title(&title, selected.station_name.as_deref().unwrap_or_default())
            {
                if let Some(last) = occupied.last_mut()
                    && from <= last.to
                {
                    last.to = last.to.max(to);
                } else if occupied.len() >= 32 {
                    occupied.clear();
                    occupied.push(self.window);
                } else {
                    occupied.push(TimeWindow { from, to });
                }
            }
            self.output.complete &= explicit_end
                && !oversized_subtitle
                && from <= cursor
                && to > from
                && usable_title(&title, &selected.name)
                && selected
                    .station_name
                    .as_ref()
                    .is_some_and(|name| usable_title(&title, name))
                && length <= MAX_TITLE as i64;
            cursor = cursor.max(to);
            if length > MAX_TITLE as i64 || to <= from {
                continue;
            }
            listed |= !title.trim().is_empty();
            // An unread subtitle could contradict the title or mark a
            // replay. It cannot provide evidence for this airing.
            if oversized_subtitle {
                continue;
            }
            let description = if (self.wants_description)(&SportsDescriptionInput {
                title: &title,
                sub_title: sub_title.as_deref(),
                category: &category,
                broadcast,
                start: from,
                published_end: explicit_end.then_some(to),
                verified_station: selected
                    .station_name
                    .as_deref()
                    .filter(|_| binding.verified),
            }) {
                self.store.sports_description_at(row.get(6)?, start)?
            } else {
                None
            };
            let retained = (self.retain)(
                &title,
                sub_title.as_deref(),
                &category,
                description.as_deref(),
                from,
            );
            if !retained
                && (self.additional_listings.len() == MAX_AIRINGS
                    || !(self.supplement)(&title, &category))
            {
                continue;
            }
            let candidate = &binding.candidate;
            let revision = digest([
                self.source.0.to_string(),
                self.incarnation.clone(),
                selected.key.content.to_string(),
                candidate.feed.0.to_string(),
                candidate.incarnation.clone(),
                candidate.epg_channel.clone(),
                from.to_string(),
                to.to_string(),
                title.clone(),
                category.clone(),
                explicit_end.to_string(),
                // Preserve existing dismissals when an identical reimport
                // records why the guide end was shortened.
                (flags & !PROGRAM_OVERLAP_TRIMMED).to_string(),
                binding.verified.to_string(),
                selected.station_name.clone().unwrap_or_default(),
            ]);
            let airing = SportsAiring {
                channel: selected.key.clone(),
                source_incarnation: self.incarnation.clone(),
                source_name: self.source_name.clone(),
                channel_name: selected.name.clone(),
                station_name: selected.station_name.clone(),
                station: Some(candidate.clone()),
                station_verified: binding.verified,
                from,
                to,
                title,
                sub_title,
                category,
                description,
                explicit_end,
                overlap_trimmed: flags & PROGRAM_OVERLAP_TRIMMED != 0,
                broadcast,
                fresh_until: binding.fresh_until,
                revision,
            };
            if retained {
                self.output.airings.push(airing);
            } else {
                self.additional_listings.push(airing);
            }
        }
        self.output.complete &= cursor >= self.window.to;
        Ok(!listed)
    }
}

fn usable_title(title: &str, channel: &str) -> bool {
    let title = title.trim();
    !title.is_empty()
        && !title.eq_ignore_ascii_case(channel.trim())
        && ![
            "no information",
            "no program",
            "to be announced",
            "tba",
            "off air",
        ]
        .iter()
        .any(|filler| title.eq_ignore_ascii_case(filler))
}
