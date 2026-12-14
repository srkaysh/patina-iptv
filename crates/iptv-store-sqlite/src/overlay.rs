//! User overlays: favorites, hidden, blocked, custom name and number, EPG
//! override, and the orphan report over every overlay table.
//!
//! Setters accept any channel id, present or not: overlays are keyed by
//! stable id and may be written before the channel is (re)imported, for
//! example when restoring a backup.

use std::collections::HashSet;

use iptv_providers::ContentId;
use rusqlite::types::Value;
use rusqlite::{Connection, params};

use crate::error::Result;
use crate::sources::ensure_source;
use crate::{SourceId, Store, search};

fn favorite_ids(conn: &Connection, source: SourceId) -> Result<Vec<String>> {
    let mut stmt = conn.prepare_cached(
        "SELECT channel_id FROM favorites WHERE source_id = ?1 ORDER BY position",
    )?;
    Ok(stmt
        .query_map([source.0], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}

/// A favorite edit for [`Store::apply_favorite_ops`]. Each names its
/// playlist by id and, when known, by the playlist's `uid`
/// ([`Store::source_uids`]): playlist ids are reused after a delete, so an
/// edit made for a deleted playlist must not reach a new one with its id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FavoriteOp {
    /// Adds a favorite at the end of the one list, or removes it.
    Set {
        source: SourceId,
        uid: Option<String>,
        channel: String,
        on: bool,
    },
    /// Place assignment ([`iptv_core::favorites::Favorites::place`]): the
    /// named favorites take, in this order, the places they hold now.
    /// Every other favorite keeps its place.
    Place {
        view: Vec<(SourceId, Option<String>, String)>,
    },
    /// Removes a favorite whose channel is missing from the playlist's
    /// stored catalog. One whose channel is back by the time this commits
    /// is kept, and reported ([`FavoriteBatch::kept`]).
    RemoveMissing {
        source: SourceId,
        uid: Option<String>,
        channel: String,
    },
}

/// What [`Store::apply_favorite_ops`] did besides what it was asked.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FavoriteBatch {
    /// Playlists whose edits were no-ops: gone, or with another `uid`.
    pub skipped: Vec<SourceId>,
    /// Favorites a [`FavoriteOp::RemoveMissing`] kept: their channel is back.
    pub kept: Vec<(SourceId, String)>,
}

fn all_favorite_rows(conn: &Connection) -> Result<Vec<(SourceId, String, i64)>> {
    let mut stmt = conn.prepare_cached(
        "SELECT source_id, channel_id, position FROM favorites
         ORDER BY position, source_id, channel_id",
    )?;
    Ok(stmt
        .query_map([], |row| {
            Ok((SourceId(row.get(0)?), row.get(1)?, row.get(2)?))
        })?
        .collect::<rusqlite::Result<_>>()?)
}

/// Whether `source` exists with `uid` (with any uid when `None`).
/// `known` caches each playlist's row for one batch: `None` when it has none.
fn source_matches(
    conn: &Connection,
    known: &mut std::collections::HashMap<SourceId, Option<Option<String>>>,
    source: SourceId,
    uid: &Option<String>,
) -> Result<bool> {
    use rusqlite::OptionalExtension;
    let row = match known.entry(source) {
        std::collections::hash_map::Entry::Occupied(row) => row.into_mut(),
        std::collections::hash_map::Entry::Vacant(slot) => slot.insert(
            conn.query_row("SELECT uid FROM sources WHERE id = ?1", [source.0], |r| {
                r.get(0)
            })
            .optional()?,
        ),
    };
    Ok(match (&*row, uid) {
        (None, _) => false,
        (Some(_), None) => true,
        (Some(stored), Some(uid)) => stored.as_ref() == Some(uid),
    })
}

fn place_favorites(conn: &Connection, view: &[(SourceId, String)]) -> Result<()> {
    let rows = all_favorite_rows(conn)?;
    let mut positions: Vec<i64> = rows.iter().map(|(_, _, p)| *p).collect();
    let mut favorites = iptv_core::favorites::Favorites::from_keys(
        rows.iter()
            .map(|(source, channel, _)| (*source, channel.clone())),
    );
    favorites.place(view);
    // Ranks are distinct after `0029` and every append; renumber if not.
    if positions.windows(2).any(|pair| pair[0] >= pair[1]) {
        positions = (0..rows.len() as i64).collect();
    }
    let mut stmt = conn.prepare_cached(
        "UPDATE favorites SET position = ?3 WHERE source_id = ?1 AND channel_id = ?2",
    )?;
    for (at, (source, channel)) in favorites.keys().iter().enumerate() {
        let (was_source, was_channel, was_position) = &rows[at];
        if (was_source, was_channel, *was_position) != (source, channel, positions[at]) {
            stmt.execute(params![source.0, channel, positions[at]])?;
        }
    }
    Ok(())
}

pub(crate) fn set_favorite_row(
    conn: &Connection,
    source: SourceId,
    channel: &str,
    on: bool,
    now: i64,
) -> Result<()> {
    if on {
        conn.execute(
            "INSERT OR IGNORE INTO favorites (source_id, channel_id, position, added_at)
             VALUES (?1, ?2, (SELECT COALESCE(MAX(position) + 1, 0) FROM favorites), ?3)",
            params![source.0, channel, now],
        )?;
    } else {
        conn.execute(
            "DELETE FROM favorites WHERE source_id = ?1 AND channel_id = ?2",
            params![source.0, channel],
        )?;
    }
    Ok(())
}

/// A `channel_overlays` row with nothing customized left.
const EMPTY_OVERLAY: &str = "custom_name IS NULL AND custom_number IS NULL \
    AND hidden = 0 AND blocked = 0 AND epg_mode IS NULL";

/// Which guide a channel uses instead of automatic matching.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EpgOverride {
    /// Show no guide for this channel.
    Disabled,
    /// Use channel `epg_channel` of the EPG source keyed `epg_source`
    /// (an opaque key chosen by the EPG layer, never a URL with secrets).
    Xmltv {
        epg_source: String,
        epg_channel: String,
    },
}

impl EpgOverride {
    /// Channel `epg_channel` of the playlist source's guide feed `feed`
    /// (the feed id is the opaque key).
    pub fn for_feed(feed: iptv_epg::FeedId, epg_channel: impl Into<String>) -> Self {
        Self::Xmltv {
            epg_source: feed.0.to_string(),
            epg_channel: epg_channel.into(),
        }
    }

    /// The feed of [`EpgOverride::for_feed`]; `None` for another key.
    pub fn feed(&self) -> Option<iptv_epg::FeedId> {
        match self {
            Self::Xmltv { epg_source, .. } => epg_source.parse().ok().map(iptv_epg::FeedId),
            Self::Disabled => None,
        }
    }

    /// What EPG matching applies: a key that names no feed matches the
    /// channel id in every feed.
    pub fn to_override(&self) -> iptv_epg::Override {
        match self {
            Self::Disabled => iptv_epg::Override::NoEpg,
            Self::Xmltv { epg_channel, .. } => iptv_epg::Override::Epg {
                source: self.feed(),
                epg_id: epg_channel.clone(),
            },
        }
    }

    pub(crate) fn from_columns(
        mode: Option<String>,
        source: Option<String>,
        channel: Option<String>,
    ) -> Option<Self> {
        match mode.as_deref() {
            Some("none") => Some(Self::Disabled),
            Some("xmltv") => Some(Self::Xmltv {
                epg_source: source.unwrap_or_default(),
                epg_channel: channel.unwrap_or_default(),
            }),
            _ => None,
        }
    }
}

/// Customizations whose channel is not in the current catalog. They are
/// kept and apply again when the id returns.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct OrphanedOverlay {
    pub source_id: SourceId,
    pub channel_id: ContentId,
    pub favorite: bool,
    /// Name, number, hidden, blocked or EPG override.
    pub customized: bool,
    /// Has a place in a manual order.
    pub ordered: bool,
    /// Member of at least one custom group.
    pub in_custom_group: bool,
}

/// Every overlay table as `(source_id, channel_id, favorite, customized,
/// ordered, in_custom_group)` rows.
const OVERLAY_ROWS: &str = "
    SELECT source_id, channel_id, 1 AS favorite, 0 AS customized, 0 AS ordered, 0 AS grouped
        FROM favorites
    UNION ALL SELECT source_id, channel_id, 0, 1, 0, 0 FROM channel_overlays
    UNION ALL SELECT source_id, channel_id, 0, 0, 1, 0 FROM manual_order
    UNION ALL SELECT g.source_id, m.channel_id, 0, 0, 0, 1
        FROM custom_group_members m JOIN custom_groups g ON g.id = m.group_id";

/// Deletes a source's orphans, one statement per overlay table.
const PURGE_ORPHANS: &[&str] = &[
    "DELETE FROM favorites WHERE source_id = ?1 AND NOT EXISTS (
         SELECT 1 FROM channels c WHERE c.source_id = ?1 AND c.id = favorites.channel_id)",
    "DELETE FROM channel_overlays WHERE source_id = ?1 AND NOT EXISTS (
         SELECT 1 FROM channels c WHERE c.source_id = ?1 AND c.id = channel_overlays.channel_id)",
    "DELETE FROM manual_order WHERE source_id = ?1 AND NOT EXISTS (
         SELECT 1 FROM channels c WHERE c.source_id = ?1 AND c.id = manual_order.channel_id)",
    "DELETE FROM custom_group_members
     WHERE group_id IN (SELECT id FROM custom_groups WHERE source_id = ?1) AND NOT EXISTS (
         SELECT 1 FROM channels c WHERE c.source_id = ?1 AND c.id = custom_group_members.channel_id)",
];

/// Sets `channel_overlays` columns, then drops the row if it became empty.
/// Column names are fixed identifiers from this module.
fn set_overlay_columns(
    conn: &Connection,
    source: SourceId,
    id: &ContentId,
    columns: &[(&str, Value)],
    now: i64,
) -> Result<()> {
    ensure_source(conn, source)?;
    let names: Vec<&str> = columns.iter().map(|(c, _)| *c).collect();
    let placeholders: Vec<String> = (0..columns.len()).map(|i| format!("?{}", i + 4)).collect();
    let updates: Vec<String> = names
        .iter()
        .map(|c| format!("{c} = excluded.{c}"))
        .collect();
    let sql = format!(
        "INSERT INTO channel_overlays (source_id, channel_id, updated_at, {})
         VALUES (?1, ?2, ?3, {})
         ON CONFLICT (source_id, channel_id) DO UPDATE
         SET updated_at = excluded.updated_at, {}",
        names.join(", "),
        placeholders.join(", "),
        updates.join(", ")
    );
    let mut args = vec![
        Value::Integer(source.0),
        Value::Text(id.as_str().to_owned()),
        Value::Integer(now),
    ];
    args.extend(columns.iter().map(|(_, v)| v.clone()));
    conn.execute(&sql, rusqlite::params_from_iter(args))?;
    conn.execute(
        &format!(
            "DELETE FROM channel_overlays WHERE source_id = ?1 AND channel_id = ?2 AND {EMPTY_OVERLAY}"
        ),
        params![source.0, id.as_str()],
    )?;
    Ok(())
}

/// Ids of the source's current channels.
pub(crate) fn present_ids(conn: &Connection, source: SourceId) -> Result<HashSet<String>> {
    let mut stmt = conn.prepare_cached("SELECT id FROM channels WHERE source_id = ?1")?;
    let ids = stmt
        .query_map([source.0], |r| r.get(0))?
        .collect::<rusqlite::Result<HashSet<String>>>()?;
    Ok(ids)
}

impl Store {
    fn set_column(
        &mut self,
        source: SourceId,
        id: &ContentId,
        column: &str,
        value: Value,
    ) -> Result<()> {
        let now = self.now();
        let tx = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        set_overlay_columns(&tx, source, id, &[(column, value)], now)?;
        tx.commit()?;
        Ok(())
    }

    /// One playlist's saved favorites in order, including channels absent
    /// from the latest import.
    pub fn favorite_keys(&self, source: SourceId) -> Result<Vec<String>> {
        favorite_ids(&self.conn, source)
    }

    /// Every saved favorite of every playlist, in the one favorites order,
    /// including channels absent from the latest import.
    pub fn all_favorites(&self) -> Result<Vec<(SourceId, String)>> {
        Ok(all_favorite_rows(&self.conn)?
            .into_iter()
            .map(|(source, channel, _)| (source, channel))
            .collect())
    }

    /// Each playlist's `uid`: set once when the playlist is added, never
    /// changed by an edit, and never given to another playlist.
    pub fn source_uids(&self) -> Result<Vec<(SourceId, String)>> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT id, uid FROM sources WHERE uid IS NOT NULL ORDER BY id")?;
        Ok(stmt
            .query_map([], |row| Ok((SourceId(row.get(0)?), row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Applies favorite edits in order, in one transaction. An edit for a
    /// playlist that is gone or whose `uid` differs is a no-op, never an
    /// error, so it cannot undo the rest; so is a reorder naming a channel
    /// that is not a favorite, or an unstar of one. Starring a channel the
    /// catalog lacks is not refused: favorites outlive catalogs. Reports the
    /// playlists whose edits were skipped and the missing favorites kept.
    pub fn apply_favorite_ops(&mut self, ops: &[FavoriteOp]) -> Result<FavoriteBatch> {
        let now = self.now();
        let tx = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let mut known = std::collections::HashMap::new();
        let mut skipped = Vec::new();
        let mut kept = Vec::new();
        let mut skip = |source: SourceId| {
            if !skipped.contains(&source) {
                skipped.push(source);
            }
        };
        for op in ops {
            match op {
                FavoriteOp::Set {
                    source,
                    uid,
                    channel,
                    on,
                } => {
                    if source_matches(&tx, &mut known, *source, uid)? {
                        set_favorite_row(&tx, *source, channel, *on, now)?;
                    } else {
                        skip(*source);
                    }
                }
                FavoriteOp::Place { view } => {
                    let mut named = Vec::with_capacity(view.len());
                    for (source, uid, channel) in view {
                        if source_matches(&tx, &mut known, *source, uid)? {
                            named.push((*source, channel.clone()));
                        } else {
                            skip(*source);
                        }
                    }
                    place_favorites(&tx, &named)?;
                }
                FavoriteOp::RemoveMissing {
                    source,
                    uid,
                    channel,
                } => {
                    if !source_matches(&tx, &mut known, *source, uid)? {
                        skip(*source);
                        continue;
                    }
                    let removed = tx.execute(
                        "DELETE FROM favorites WHERE source_id = ?1 AND channel_id = ?2
                         AND NOT EXISTS (SELECT 1 FROM channels c
                                         WHERE c.source_id = ?1 AND c.id = ?2)",
                        params![source.0, channel],
                    )?;
                    let still: bool = tx.query_row(
                        "SELECT EXISTS (SELECT 1 FROM favorites
                                        WHERE source_id = ?1 AND channel_id = ?2)",
                        params![source.0, channel],
                        |r| r.get(0),
                    )?;
                    if removed == 0 && still {
                        kept.push((*source, channel.clone()));
                    }
                }
            }
        }
        tx.commit()?;
        Ok(FavoriteBatch { skipped, kept })
    }

    /// The favorites of `sources` whose channel is not in the playlist's
    /// stored catalog (its last successful import), in the favorites order.
    /// Hidden and blocked channels are stored, so they are never missing.
    pub fn missing_favorites(&self, sources: &[SourceId]) -> Result<Vec<(SourceId, String)>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT f.source_id, f.channel_id, f.position FROM favorites f
             WHERE f.source_id = ?1 AND NOT EXISTS (
                 SELECT 1 FROM channels c WHERE c.source_id = f.source_id AND c.id = f.channel_id)",
        )?;
        let mut missing = Vec::new();
        for source in sources {
            for row in stmt.query_map([source.0], |row| {
                Ok((
                    row.get::<_, i64>(2)?,
                    SourceId(row.get(0)?),
                    row.get::<_, String>(1)?,
                ))
            })? {
                missing.push(row?);
            }
        }
        missing.sort();
        Ok(missing
            .into_iter()
            .map(|(_, source, channel)| (source, channel))
            .collect())
    }

    /// Adds to (at the end of the one favorites list) or removes from
    /// favorites. Idempotent.
    pub fn set_favorite(&mut self, source: SourceId, id: &ContentId, on: bool) -> Result<()> {
        let now = self.now();
        let tx = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        ensure_source(&tx, source)?;
        set_favorite_row(&tx, source, id.as_str(), on, now)?;
        tx.commit()?;
        Ok(())
    }

    /// Flips the favorite flag; returns the new state.
    pub fn toggle_favorite(&mut self, source: SourceId, id: &ContentId) -> Result<bool> {
        let on = !self.is_favorite(source, id)?;
        self.set_favorite(source, id, on)?;
        Ok(on)
    }

    pub fn is_favorite(&self, source: SourceId, id: &ContentId) -> Result<bool> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM favorites WHERE source_id = ?1 AND channel_id = ?2)",
            params![source.0, id.as_str()],
            |r| r.get(0),
        )?)
    }

    pub fn set_hidden(&mut self, source: SourceId, id: &ContentId, hidden: bool) -> Result<()> {
        self.set_column(source, id, "hidden", Value::from(hidden))
    }

    /// Parental block: blocked channels stay listed (flagged) by default.
    pub fn set_blocked(&mut self, source: SourceId, id: &ContentId, blocked: bool) -> Result<()> {
        self.set_column(source, id, "blocked", Value::from(blocked))
    }

    /// Sets a custom name, or restores the provider name with `None`.
    /// Blank names restore too.
    pub fn rename_channel(
        &mut self,
        source: SourceId,
        id: &ContentId,
        name: Option<&str>,
    ) -> Result<()> {
        self.rename_channel_checked(source, None, id, name)
    }

    /// Sets or restores a channel's custom name only if `source` still has
    /// `incarnation` inside the accepting writer transaction.
    pub fn rename_channel_if_current(
        &mut self,
        source: SourceId,
        incarnation: &str,
        id: &ContentId,
        name: Option<&str>,
    ) -> Result<()> {
        self.rename_channel_checked(source, Some(incarnation), id, name)
    }

    fn rename_channel_checked(
        &mut self,
        source: SourceId,
        incarnation: Option<&str>,
        id: &ContentId,
        name: Option<&str>,
    ) -> Result<()> {
        let now = self.now();
        let fts = self.fts_index;
        let value = name
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .map_or(Value::Null, |n| Value::Text(n.to_owned()));
        let tx = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if let Some(expected) = incarnation {
            crate::guide_revisions::ensure_source_incarnation(&tx, source, expected)?;
        }
        set_overlay_columns(&tx, source, id, &[("custom_name", value)], now)?;
        search::reindex_channel(&tx, fts, source, id)?;
        tx.commit()?;
        Ok(())
    }

    /// Sets a custom number, or restores the provider number with `None`.
    pub fn renumber_channel(
        &mut self,
        source: SourceId,
        id: &ContentId,
        number: Option<u32>,
    ) -> Result<()> {
        let value = number.map_or(Value::Null, |n| Value::Integer(i64::from(n)));
        self.set_column(source, id, "custom_number", value)
    }

    /// Overrides which guide the channel shows; `None` restores automatic
    /// matching.
    pub fn set_epg_override(
        &mut self,
        source: SourceId,
        id: &ContentId,
        epg: Option<&EpgOverride>,
    ) -> Result<()> {
        self.set_epg_override_inner(source, None, id, epg)
    }

    /// Overrides which guide the channel shows only if `source` still has
    /// `expected` incarnation inside the same immediate writer transaction.
    pub fn set_epg_override_if_current(
        &mut self,
        source: SourceId,
        expected: &str,
        id: &ContentId,
        epg: Option<&EpgOverride>,
    ) -> Result<()> {
        self.set_epg_override_inner(source, Some(expected), id, epg)
    }

    fn set_epg_override_inner(
        &mut self,
        source: SourceId,
        expected: Option<&str>,
        id: &ContentId,
        epg: Option<&EpgOverride>,
    ) -> Result<()> {
        let (mode, epg_source, epg_channel) = match epg {
            None => (Value::Null, Value::Null, Value::Null),
            Some(EpgOverride::Disabled) => (Value::Text("none".into()), Value::Null, Value::Null),
            Some(EpgOverride::Xmltv {
                epg_source,
                epg_channel,
            }) => (
                Value::Text("xmltv".into()),
                epg_source.clone().into(),
                epg_channel.clone().into(),
            ),
        };
        let now = self.now();
        let tx = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if let Some(expected) = expected {
            crate::guide_revisions::ensure_source_incarnation(&tx, source, expected)?;
        }
        set_overlay_columns(
            &tx,
            source,
            id,
            &[
                ("epg_mode", mode),
                ("epg_source", epg_source),
                ("epg_channel", epg_channel),
            ],
            now,
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Overlay rows whose channel is not in the current catalog, for one
    /// source or all.
    pub fn orphaned_overlays(&self, source: Option<SourceId>) -> Result<Vec<OrphanedOverlay>> {
        let sql = format!(
            "SELECT x.source_id, x.channel_id, MAX(x.favorite), MAX(x.customized),
                 MAX(x.ordered), MAX(x.grouped)
             FROM ({OVERLAY_ROWS}) x
             WHERE (?1 IS NULL OR x.source_id = ?1)
               AND NOT EXISTS (SELECT 1 FROM channels c
                               WHERE c.source_id = x.source_id AND c.id = x.channel_id)
             GROUP BY x.source_id, x.channel_id
             ORDER BY x.source_id, x.channel_id"
        );
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let rows = stmt.query_map([source.map(|s| s.0)], |r| {
            Ok(OrphanedOverlay {
                source_id: SourceId(r.get(0)?),
                channel_id: ContentId::from_stored(r.get::<_, String>(1)?),
                favorite: r.get(2)?,
                customized: r.get(3)?,
                ordered: r.get(4)?,
                in_custom_group: r.get(5)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Deletes a source's orphaned overlays. Returns the rows removed.
    pub fn purge_orphaned_overlays(&mut self, source: SourceId) -> Result<usize> {
        let tx = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let mut removed = 0;
        for sql in PURGE_ORPHANS {
            removed += tx.execute(sql, [source.0])?;
        }
        tx.commit()?;
        Ok(removed)
    }
}
