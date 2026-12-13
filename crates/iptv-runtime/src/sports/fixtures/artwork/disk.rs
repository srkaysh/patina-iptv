//! Fixed-size hash buckets bound storage without a separate index. Within a
//! bucket, newest downloads come first and the oldest are evicted on overflow.
use super::{
    ArtworkCache, ArtworkPolicy, Asset, RestoredLogo, Services, TeamLogo, VettedArtwork, Work, vet,
};
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::sync::Mutex;

const FRESH: i64 = 30 * 24 * 60 * 60;
const HEADER: usize = 32 + 8 + 4 + 32;
const CAPACITY: usize = super::MAX_BYTES + HEADER;
const BUCKETS: usize = 50 * 1024 * 1024 / CAPACITY;
type Key = [u8; 32];

fn key(policy: &ArtworkPolicy, asset: &Asset) -> Key {
    let mut hash = Sha256::new();
    for part in [
        &policy.provider,
        &policy.revision,
        &asset.team.0,
        &asset.href,
        asset.variant.as_deref().unwrap_or_default(),
        &asset.revision,
    ]
    .into_iter()
    .chain(policy.origins.iter().map(String::as_str))
    {
        hash.update(part.as_bytes());
        hash.update([0]);
    }
    hash.finalize().into()
}

fn path(owner: &Services, bucket: usize) -> PathBuf {
    owner
        .directory()
        .join(format!("sports-logos-v1-{bucket}.bin"))
}

pub(super) fn purge(owner: &Services) {
    if owner.ports().file_storage {
        for bucket in 0..BUCKETS {
            let file = path(owner, bucket);
            drop(owner.files().remove(crate::file_writer::temporary(&file)));
            drop(owner.files().remove(file));
        }
    }
}

fn bucket(owner: &Services, key: &Key) -> (PathBuf, Vec<u8>) {
    let path = path(
        owner,
        usize::from(u16::from_be_bytes([key[0], key[1]])) % BUCKETS,
    );
    let bytes = owner
        .files()
        .read_limited(&path, CAPACITY as u64)
        .unwrap_or_default();
    (path, bytes)
}

fn records(mut data: &[u8]) -> impl Iterator<Item = &[u8]> {
    std::iter::from_fn(move || {
        let len = u32::from_be_bytes(data.get(40..44)?.try_into().ok()?) as usize;
        if len > super::MAX_BYTES {
            return None;
        }
        let (record, rest) = data.split_at_checked(HEADER + len)?;
        data = rest;
        Some(record)
    })
}

fn prepend(previous: &[u8], key: &Key, now: i64, bytes: &[u8]) -> Vec<u8> {
    let mut next = Vec::with_capacity(CAPACITY.min(previous.len() + HEADER + bytes.len()));
    next.extend(key);
    next.extend(now.to_be_bytes());
    next.extend((bytes.len() as u32).to_be_bytes());
    next.extend(
        Sha256::new()
            .chain_update(&next)
            .chain_update(bytes)
            .finalize(),
    );
    next.extend(bytes);
    for record in records(previous).filter(|r| &r[..32] != key) {
        if next.len() + record.len() > CAPACITY {
            break;
        }
        next.extend(record);
    }
    next
}

impl ArtworkCache {
    pub(super) async fn restore_disk(&self, logo: &TeamLogo, now: i64) -> Option<RestoredLogo> {
        if !self.owner.ports().file_storage || !self.owner.is_current() {
            return None;
        }
        let transport = self.transport.as_ref()?;
        let probe = transport.probe;
        let asset = Asset::from_candidate(&logo.candidate, TeamLogo::REVISION)?;
        let (generation, key) = {
            let state = self.state.lock().ok()?;
            let policy = state.policy.as_ref()?;
            if state.visibility != super::ArtworkVisibility::Visible
                || !policy.allows(&logo.provider, &asset.href)
            {
                return None;
            }
            (state.generation, key(policy, &asset))
        };
        let permit = transport.reads.clone().acquire_owned().await.ok()?;
        let owner = self.owner.clone();
        let (expires, image) = self
            .owner
            .spawn_blocking(move || {
                let _permit = permit;
                let (_, data) = bucket(&owner, &key);
                let record = records(&data).find(|r| r[..32] == key)?;
                let fetched = i64::from_be_bytes(record[32..40].try_into().ok()?);
                let bytes = &record[HEADER..];
                let checksum = Sha256::new()
                    .chain_update(&record[..44])
                    .chain_update(bytes)
                    .finalize();
                if fetched > now || checksum[..] != record[44..HEADER] {
                    return None;
                }
                Some((
                    fetched.saturating_add(FRESH),
                    vet(bytes.to_vec(), probe).ok()?,
                ))
            })
            .await
            .ok()??;
        let mut state = self.state.lock().ok()?;
        if state.generation != generation || !self.owner.is_current() {
            return None;
        }
        // The worker can finish after another row has refreshed the same
        // asset. Preserve both successful downloads and the retry cooldown.
        if let Some(entry) = state
            .entries
            .iter()
            .find(|entry| entry.asset == asset && (entry.valid(now) || entry.fetched > now))
        {
            return Some(RestoredLogo {
                image: entry.loaded.clone().unwrap_or(image),
                stale: false,
            });
        }
        let stale = now >= expires;
        if !stale {
            state.retain_until(asset, Some(image.clone()), now, expires);
        }
        Some(RestoredLogo { image, stale })
    }
}

impl Work {
    pub(super) async fn save_disk(&self, owner: &Services, image: &VettedArtwork) {
        if !owner.ports().file_storage {
            return;
        }
        let Some(state) = self.state.upgrade() else {
            return;
        };
        let asset = self.asset.clone();
        let ticket = self.ticket;
        let now = self.now;
        let image = image.clone();
        let writer = owner.clone();
        let _ = owner
            .spawn_blocking(move || {
                // Serialize read/modify/queue. Files::read_limited sees pending writes.
                static UPDATE: Mutex<()> = Mutex::new(());
                let _guard = UPDATE.lock().ok()?;
                let key = key(state.lock().ok()?.policy.as_ref()?, &asset);
                let (path, previous) = bucket(&writer, &key);
                let content = prepend(&previous, &key, now, image.bytes());
                // Queue under the same lock as policy revocation so a late write
                // cannot undo a queued purge.
                let state = state.lock().ok()?;
                if writer.is_current() && state.in_flight.get(&asset)?.ticket == ticket {
                    drop(writer.files().write(path, content));
                }
                Some(())
            })
            .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collisions_preserve_newest_records_within_the_disk_budget() {
        let first = prepend(&[], &[1; 32], 1, &[7; 256]);
        let both = prepend(&first, &[2; 32], 2, &[8; 256]);
        assert_eq!(records(&both).count(), 2);
        let updated = prepend(&both, &[1; 32], 3, &[9; 256]);
        assert_eq!(
            records(&updated).map(|r| r[HEADER]).collect::<Vec<_>>(),
            [9, 8]
        );
        let full = prepend(&updated, &[3; 32], 4, &vec![0; super::super::MAX_BYTES]);
        assert_eq!(records(&full).count(), 1);
        assert!(full.len() * BUCKETS <= 50 * 1024 * 1024);
        assert_eq!(records(&full[..full.len() - 1]).count(), 0);
    }
}
