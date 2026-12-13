//! Read a standalone TiviMate database in isolation. Only source settings
//! and stable provider identities cross into the live library.

use std::collections::HashMap;
use std::io::Read;

use iptv_core::add_playlist::{UrlScheme, validate_url};
use iptv_providers::id::{ContentId, GroupId};
use iptv_providers::model::{
    ContentKind, M3uSourceConfig, Source, SourceConfig, SourceKind, XtreamCredentials,
};
use iptv_providers::{Secret, SecretUrl, content_url, xtream};
use rusqlite::{Connection, MAIN_DB, config::DbConfig, limits::Limit, params};

use crate::{SourceId, Store, StoreError, error::Result};

struct Playlist {
    source: Source,
    favorites: Vec<ContentId>,
    hidden: Vec<GroupId>,
}

/// A validated selection. Contains logins and must never be logged.
pub struct Migration {
    playlists: Vec<Playlist>,
    skipped: usize,
}

impl Migration {
    pub fn count(&self) -> usize {
        self.playlists.len()
    }
    pub fn skipped(&self) -> usize {
        self.skipped
    }
}

fn config(location: &str, user_agent: Option<String>) -> Option<SourceConfig> {
    let user_agent = user_agent.filter(|s| !s.is_empty() && !s.contains(char::is_control));
    if let Some(json) = location.strip_prefix("xc:") {
        let data: serde_json::Value = serde_json::from_str(json).ok()?;
        let field = |key: &str| {
            data.get(key)?
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        };
        Some(SourceConfig::Xtream(XtreamCredentials {
            server_url: xtream::normalize_server_url(field("h")?).ok()?,
            username: Secret::new(field("u")?),
            password: Secret::new(field("p")?),
            user_agent,
        }))
    } else {
        validate_url(location, UrlScheme::Required).ok()?;
        content_url::validate_uncredentialed_http(location).ok()?;
        Some(SourceConfig::M3u(M3uSourceConfig {
            location: SecretUrl::new(location),
            user_agent,
            referrer: None,
            origin: None,
        }))
    }
}

/// Reads only the expected tables, without opening a path or running migrations.
pub fn read(mut input: impl Read, size: usize) -> Result<Migration> {
    let invalid = || StoreError::Unavailable("unsupported_playlist_database");
    if !(100..=128 * 1024 * 1024).contains(&size) {
        return Err(invalid());
    }
    let mut header = [0; 20];
    input.read_exact(&mut header).map_err(|_| invalid())?;
    if !header.starts_with(b"SQLite format 3\0") {
        return Err(invalid());
    }
    // Android may leave the checkpointed snapshot marked for WAL. SQLite's
    // read-only memory VFS cannot open a companion WAL.
    if header[18..] == [2, 2] {
        header[18..].fill(1);
    }
    crate::initialize_sqlite()?;
    let mut db = Connection::open_in_memory()?;
    db.deserialize_read_exact(MAIN_DB, header.as_slice().chain(&mut input), size, true)?;
    if input.read(&mut [0]).map_err(|_| invalid())? != 0 {
        return Err(invalid());
    }
    db.set_db_config(DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, false)?;
    db.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_VIEW, false)?;
    db.set_limit(Limit::SQLITE_LIMIT_LENGTH, 256 * 1024)?;
    db.execute_batch("PRAGMA query_only=ON; PRAGMA temp_store=MEMORY")?;
    let mut ticks = 0;
    db.progress_handler(
        10_000,
        Some(move || {
            ticks += 1;
            ticks > 5000
        }),
    )?;

    let mut migration = Migration {
        playlists: Vec::new(),
        skipped: 0,
    };
    let mut index = HashMap::new();
    let mut sources = db.prepare(
        "SELECT id,name,url,user_agent,is_enabled FROM playlists ORDER BY position,id LIMIT 501",
    )?;
    let mut rows = sources.query([])?;
    while let Some(row) = rows.next()? {
        if migration.count() + migration.skipped >= 500 {
            return Err(invalid());
        }
        let location: String = row.get(2)?;
        let enabled: bool = row.get(4)?;
        let Some(config) = config(location.trim(), row.get(3)?).filter(|_| enabled) else {
            migration.skipped += 1;
            continue;
        };
        let name: String = row.get(1)?;
        let name = name.trim();
        let name = if name.is_empty() || name.contains("://") {
            "TiviMate"
        } else {
            name
        };
        index.insert(row.get::<_, i64>(0)?, migration.count());
        migration.playlists.push(Playlist {
            source: Source {
                name: name.to_owned(),
                config,
            },
            favorites: Vec::new(),
            hidden: Vec::new(),
        });
    }

    let mut channels = db.prepare(
        "SELECT playlist_id,xc_id,url,name FROM channels
        WHERE is_favorite=1 AND deleted_time IS NULL LIMIT 50001",
    )?;
    let mut rows = channels.query([])?;
    let mut remaining = 50000usize;
    while let Some(row) = rows.next()? {
        remaining = remaining.checked_sub(1).ok_or_else(invalid)?;
        let Some(&i) = index.get(&row.get::<_, i64>(0)?) else {
            continue;
        };
        let list = &mut migration.playlists[i];
        let id = match list.source.kind() {
            SourceKind::Xtream => {
                let Some(id) = row.get::<_, Option<i64>>(1)? else {
                    continue;
                };
                ContentId::from_provider(SourceKind::Xtream, ContentKind::Live, &id.to_string())
            }
            SourceKind::M3u => {
                ContentId::from_m3u(&row.get::<_, String>(2)?, &row.get::<_, String>(3)?)
            }
            _ => continue,
        };
        list.favorites.push(id);
    }
    let mut groups = db.prepare(
        "SELECT g.playlist_id,g.xc_id,g.name FROM channel_groups g
        JOIN channel_group_options o ON g.id=o.group_id AND g.playlist_id=o.playlist_id
        WHERE o.is_visible=0 AND g.is_custom=0 AND g.deleted_time IS NULL LIMIT 50001",
    )?;
    let mut rows = groups.query([])?;
    while let Some(row) = rows.next()? {
        remaining = remaining.checked_sub(1).ok_or_else(invalid)?;
        let Some(&i) = index.get(&row.get::<_, i64>(0)?) else {
            continue;
        };
        let list = &mut migration.playlists[i];
        let id = match list.source.kind() {
            SourceKind::Xtream => {
                let Some(id) = row.get::<_, Option<i64>>(1)? else {
                    continue;
                };
                GroupId::from_provider(SourceKind::Xtream, ContentKind::Live, &id.to_string())
            }
            SourceKind::M3u => GroupId::from_m3u_title(&row.get::<_, String>(2)?),
            _ => continue,
        };
        list.hidden.push(id);
    }
    Ok(migration)
}

impl Store {
    /// Append new playlists atomically. Re-importing leaves user edits alone.
    /// Build the caller's library snapshot before committing, so a failed
    /// read rolls back every source and overlay together.
    pub fn import_tivimate<T>(
        &mut self,
        migration: Migration,
        snapshot: impl FnOnce(&Self) -> Result<T>,
    ) -> Result<(Vec<SourceId>, T)> {
        let now = self.now();
        // Reserve the writer before checking for duplicates in the WAL snapshot.
        let tx = rusqlite::Transaction::new_unchecked(
            &self.conn,
            rusqlite::TransactionBehavior::Immediate,
        )?;
        let mut existing = Vec::new();
        for summary in self.sources()? {
            if let Some(stored) = self.source(summary.id)? {
                let mut config = stored.source.config;
                if let SourceConfig::Xtream(xc) = &mut config
                    && let Ok(normalized) = xtream::normalize_server_url(&xc.server_url)
                {
                    xc.server_url = normalized;
                }
                existing.push(config);
            }
        }
        let mut added = Vec::new();
        for list in migration.playlists {
            if existing
                .iter()
                .any(|config| match (config, &list.source.config) {
                    (SourceConfig::M3u(a), SourceConfig::M3u(b)) => a.location == b.location,
                    (SourceConfig::Xtream(a), SourceConfig::Xtream(b)) => {
                        a.server_url == b.server_url
                            && a.username.expose().trim() == b.username.expose()
                    }
                    _ => false,
                })
            {
                continue;
            }
            let id = crate::sources::add_source_in(&tx, &list.source, now)?;
            for favorite in list.favorites {
                crate::overlay::set_favorite_row(&tx, id, favorite.as_str(), true, now)?;
            }
            for group in list.hidden {
                tx.execute(
                    crate::library_preferences::UPSERT_GROUP_HIDDEN,
                    params![id.0, group.as_str(), true],
                )?;
            }
            existing.push(list.source.config);
            added.push(id);
        }
        let snapshot = snapshot(self)?;
        tx.commit()?;
        Ok((added, snapshot))
    }
}
