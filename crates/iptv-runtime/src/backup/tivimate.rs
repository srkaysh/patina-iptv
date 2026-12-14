//! Local import of TiviMate v1 envelopes. The format constants are public
//! interoperability parameters (github.com/ayala/tidyTIVI/blob/main/FORMAT.md).
//! The MAC detects damage, not provenance. Treat the contents as untrusted.

use std::io::{Cursor, Read};

use aes::cipher::{KeyIvInit, StreamCipher};
use hmac::{Hmac, Mac};
use sha2::Sha256;
use zeroize::Zeroizing;

use super::tivimate_db::{self, Migration};
use super::{Busy, Context, Error, Result};

const INVALID: &str = "Unsupported or damaged TiviMate backup";
const MAX_FILE: u64 = 64 * 1024 * 1024;
const HEADER: usize = 37;
const TAG: usize = 32;
const ROUNDS: u32 = 100_000;
const FORMAT_PASSWORD: &[u8] = &[
    2, 48, 98, 48, 96, 13, 22, 25, 55, 42, 47, 2, 98, 6, 4, 1, 28, 13, 2, 1, 64, 2, 4, 108, 4, 55,
    6,
];

fn matches_header(bytes: &[u8]) -> bool {
    bytes.len() >= 21 && bytes[0] == 1 && bytes[17..21] == ROUNDS.to_be_bytes()
}

impl crate::Runtime {
    /// Android document providers can omit the display name. Sniff only the
    /// public header for routing. Import still verifies the full envelope.
    pub async fn is_tivimate_backup(&self, path: std::path::PathBuf) -> bool {
        self.services()
            .spawn_blocking(move || {
                let mut header = [0; 21];
                std::fs::File::open(path)
                    .and_then(|mut f| f.read_exact(&mut header))
                    .is_ok()
                    && matches_header(&header)
            })
            .await
            .unwrap_or(false)
    }
}

/// Reads an authenticated backup on a backup worker. No files are extracted.
pub fn read(input: impl Read) -> Result<Migration> {
    let mut bytes = Zeroizing::new(Vec::new());
    input
        .take(MAX_FILE + 1)
        .read_to_end(&mut bytes)
        .context("Could not read the chosen backup")?;
    if bytes.len() <= HEADER + TAG || bytes.len() as u64 > MAX_FILE || !matches_header(&bytes) {
        return Err(INVALID.into());
    }
    let end = bytes.len() - TAG;
    let mut salt = [0; 32];
    salt[..16].copy_from_slice(&bytes[1..17]);
    salt[16..].copy_from_slice(b"k9Hm4xRpQ2nVbT7w");
    let mut key = Zeroizing::new([0; 32]);
    pbkdf2::pbkdf2_hmac::<Sha256>(FORMAT_PASSWORD, &salt, ROUNDS, &mut *key);
    let invalid = || Error::from(INVALID);
    let mut mac = Hmac::<Sha256>::new_from_slice(&*key).map_err(|_| invalid())?;
    mac.update(&bytes[..end]);
    mac.verify_slice(&bytes[end..]).map_err(|_| invalid())?;
    let mut cipher = ctr::Ctr128BE::<aes::Aes256>::new_from_slices(&*key, &bytes[21..HEADER])
        .map_err(|_| invalid())?;
    let payload = &mut bytes[HEADER..end];
    cipher.apply_keystream(payload);
    // Avoid allocating a directory index proportional to attacker-controlled
    // entry counts. Native backups have a database and a few preferences.
    let mut archive = zip::unstable::read::ZipIterable::try_new(
        Cursor::new(&*payload),
        zip::read::Config::default(),
    )
    .map_err(|_| invalid())?;
    if archive.len() > 64 {
        return Err(invalid());
    }
    let mut files = archive
        .files_with_cloned_reader(Default::default())
        .map_err(|_| invalid())?;
    while let Some(file) = files.next() {
        let database = file.map_err(|_| invalid())?;
        if database.name_raw() == b"TvPlayer.db" {
            let size = usize::try_from(database.size()).map_err(|_| invalid())?;
            return tivimate_db::read(database, size).context(INVALID);
        }
    }
    Err(invalid())
}

impl Busy {
    /// Commit the confirmed selection and use the normal library refresh path.
    pub async fn import_tivimate(&self, selection: Migration) -> Result<usize> {
        let owner = &self.0;
        if owner.restore_is_pending() {
            return Err("Cancel the scheduled restore before importing playlists".into());
        }
        if owner.parental_refresh().await.is_err() || !owner.parental_settings_allowed() {
            return Err("Unlock parental controls before changing settings".into());
        }
        let (added, snapshot) = owner
            .services()
            .catalog()
            .import_tivimate(selection, owner.parental_snapshot())
            .await
            .context("Could not import playlists")?;
        if !added.is_empty() {
            crate::library::install(owner, snapshot);
            owner.emit(crate::RuntimeEvent::LibraryChanged);
            crate::favorites::resync(owner);
            crate::data::activate_added(owner, &added);
        }
        Ok(added.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iptv_providers::id::{ContentId, GroupId};
    use iptv_providers::model::{ContentKind, Group, SourceConfig, SourceKind};
    use iptv_store_sqlite::Store;
    use std::io::Write;

    fn generated_backup() -> Vec<u8> {
        let mut db = rusqlite::Connection::open_in_memory().unwrap();
        db.execute_batch(r#"
            CREATE TABLE playlists(id,name,url,user_agent,is_enabled,position);
            INSERT INTO playlists VALUES
                (1,'Generated','xc:{"h":"https://example.invalid","u":"sample","p":"test"}',NULL,1,1),
                (2,'List','https://example.invalid/list.m3u','Generated',1,2),
                (3,'Local','file:///generated.m3u',NULL,1,3),
                (4,'Disabled','https://example.invalid/off',NULL,0,4),
                (5,'Malformed','https:example.invalid/list.m3u',NULL,1,5);
            CREATE TABLE channels(playlist_id,xc_id,url,name,is_favorite,deleted_time);
            INSERT INTO channels VALUES
                (1,42,NULL,'One',1,NULL),(1,43,NULL,'Old',1,1),
                (2,NULL,'https://example.invalid/live','Two',1,NULL);
            CREATE TABLE channel_groups(id,playlist_id,xc_id,name,is_custom,deleted_time);
            INSERT INTO channel_groups VALUES(9,1,17,'Hidden',0,NULL);
            CREATE TABLE channel_group_options(group_id,playlist_id,is_visible);
            INSERT INTO channel_group_options VALUES(9,1,0);
        "#).unwrap();
        let mut image = db.serialize(rusqlite::MAIN_DB).unwrap().to_vec();
        image[18..20].fill(2);
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        writer
            .start_file("TvPlayer.db", zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(&image).unwrap();
        let mut payload = writer.finish().unwrap().into_inner();
        // Independently derived for the synthetic all-zero salt.
        let key = [
            146, 182, 190, 48, 170, 3, 39, 201, 186, 69, 55, 116, 177, 175, 66, 42, 183, 74, 66,
            100, 45, 194, 186, 106, 192, 214, 80, 58, 102, 52, 47, 138,
        ];
        let mut bytes = vec![0; 37];
        bytes[0] = 1;
        bytes[17..21].copy_from_slice(&100_000u32.to_be_bytes());
        bytes[21..].fill(7);
        ctr::Ctr128BE::<aes::Aes256>::new(&key.into(), &[7; 16].into())
            .apply_keystream(&mut payload);
        bytes.extend(payload);
        let mut mac = Hmac::<Sha256>::new_from_slice(&key).unwrap();
        mac.update(&bytes);
        bytes.extend(mac.finalize().into_bytes());
        bytes
    }

    #[test]
    fn imports_once_and_keeps_stable_overlays_after_refresh() {
        let mut store = Store::open_in_memory().unwrap();
        let mut bytes = generated_backup();
        let selection = read(bytes.as_slice()).unwrap();
        assert_eq!((selection.count(), selection.skipped()), (2, 3));
        let (ids, sources) = store.import_tivimate(selection, Store::sources).unwrap();
        assert_eq!(sources.len(), 2);
        assert_eq!(ids.len(), 2);
        let source = store.source(ids[0]).unwrap().unwrap().source;
        let SourceConfig::Xtream(mut xc) = source.config else {
            panic!("expected Xtream")
        };
        assert_eq!(xc.username.expose(), "sample");
        assert_eq!(xc.password.expose(), "test");
        assert_eq!(store.favorite_keys(ids[0]).unwrap(), ["xt:live:42"]);
        let m3u = ContentId::from_m3u("https://example.invalid/live", "Two");
        assert!(store.is_favorite(ids[1], &m3u).unwrap());
        let group = Group {
            id: GroupId::from_provider(SourceKind::Xtream, ContentKind::Live, "17"),
            name: "Hidden".into(),
            kind: ContentKind::Live,
            provider_id: Some("17".into()),
            adult: false,
        };
        store
            .replace_catalog(ids[0], &[group], &[], &[], &[])
            .unwrap();
        assert!(store.library_groups(ids[0]).unwrap()[0].hidden);
        let mut playlist = store.source(ids[1]).unwrap().unwrap().source;
        let SourceConfig::M3u(list) = &mut playlist.config else {
            panic!("expected M3U")
        };
        list.location = iptv_providers::SecretUrl::new("https://EXAMPLE.INVALID:443/list.m3u");
        store.update_source(ids[1], &playlist).unwrap();
        xc.server_url.push_str("/player_api.php");
        store
            .update_source(
                ids[0],
                &iptv_providers::model::Source {
                    name: "Edited".into(),
                    config: SourceConfig::Xtream(xc),
                },
            )
            .unwrap();
        assert!(
            store
                .import_tivimate(read(bytes.as_slice()).unwrap(), Store::sources)
                .unwrap()
                .0
                .is_empty()
        );
        assert_eq!(store.sources().unwrap()[0].name, "Edited");

        bytes[42] ^= 1;
        assert!(read(bytes.as_slice()).is_err());
    }

    #[test]
    fn snapshot_failure_rolls_back_sources_and_overlays() {
        let mut store = Store::open_in_memory().unwrap();
        let selection = read(generated_backup().as_slice()).unwrap();
        let result = store.import_tivimate(selection, |store| {
            assert_eq!(store.sources()?.len(), 2);
            Err::<(), _>(iptv_store_sqlite::StoreError::Unavailable("generated"))
        });
        assert!(result.is_err());
        assert!(store.sources().unwrap().is_empty());
        assert!(store.all_favorites().unwrap().is_empty());
    }

    #[test]
    fn rejects_truncation_and_unbounded_work() {
        let mut bytes = [0; 70];
        bytes[0] = 1;
        bytes[17..21].copy_from_slice(&ROUNDS.to_be_bytes());
        assert!(matches_header(&bytes[..21]));
        assert!(!matches_header(&bytes[..20]));
        assert!(!matches_header(b"PATINABK\x01generated data"));
        assert!(read(&bytes[..69]).is_err());
        bytes[17..21].fill(255);
        assert!(read(bytes.as_slice()).is_err());
    }
}
