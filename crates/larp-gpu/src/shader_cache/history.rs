//! Receipt for successful VSH5 publications during one offline preparation.
//! No tracking on hits. The preparer joins all producers before reporting.
use anyhow::{Result, ensure};
use larp_pipeline::CacheKey;
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

static ACTIVE: AtomicBool = AtomicBool::new(false);
static STORES: Mutex<Option<Stores>> = Mutex::new(None);

#[derive(Default)]
struct Stores {
    count: u64,
    entries: BTreeMap<[u8; 32], [u8; 32]>,
    conflict: bool,
}

impl Stores {
    fn add(&mut self, key: [u8; 32], digest: [u8; 32]) {
        self.count += 1;
        // Concurrent identical publications can legitimately share a key.
        if let Some(previous) = self.entries.insert(key, digest) {
            self.conflict |= previous != digest;
        }
    }

    fn hashes(&self, misses: u64) -> Result<(blake3::Hash, blake3::Hash)> {
        ensure!(!self.conflict && self.count == misses, "ambiguous shader cache publications");
        let mut keys = blake3::Hasher::new();
        let mut contents = blake3::Hasher::new();
        for (&key, &digest) in &self.entries {
            let key = blake3::Hash::from_bytes(key).to_hex();
            let check = blake3::Hash::from_bytes(digest).to_hex();
            keys.update(key.as_bytes()).update(b"\n");
            contents.update(key.as_bytes()).update(b"\t").update(check.as_bytes()).update(b"\n");
        }
        Ok((keys.finalize(), contents.finalize()))
    }
}

pub(crate) struct Recording(());

pub(crate) fn begin() -> Result<Recording> {
    let mut slot = STORES.lock().unwrap_or_else(|e| e.into_inner());
    ensure!(slot.is_none(), "already recording shader publications");
    *slot = Some(Stores::default());
    ACTIVE.store(true, Ordering::Release);
    Ok(Recording(()))
}

pub(super) fn stored(key: &CacheKey, encoded: &[u8]) {
    if ACTIVE.load(Ordering::Acquire) {
        let mut slot = STORES.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(stores) = slot.as_mut() {
            let check = encoded.last_chunk::<32>().expect("VSH5 has a trailing digest");
            stores.add(*key.as_bytes(), *check);
        }
    }
}

impl Recording {
    pub(crate) fn report(self, misses: u64) -> Result<()> {
        let slot = STORES.lock().unwrap_or_else(|e| e.into_inner());
        let stores = slot.as_ref().expect("recording is scoped to the preparer");
        let (keys, contents) = stores.hashes(misses)?;
        println!(
            "history shader_stores attempts={} keys={} blake3={keys} entries_blake3={contents}",
            stores.count,
            stores.entries.len()
        );
        Ok(())
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        let mut slot = STORES.lock().unwrap_or_else(|e| e.into_inner());
        ACTIVE.store(false, Ordering::Release);
        *slot = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_shader_receipts_bind_unique_keys_and_published_content() {
        let mut stores = Stores::default();
        stores.add([2; 32], [4; 32]);
        stores.add([1; 32], [3; 32]);
        stores.add([2; 32], [4; 32]);
        let (keys, entries) = stores.hashes(3).unwrap();
        let a = "01".repeat(32);
        let b = "02".repeat(32);
        let c = "03".repeat(32);
        let d = "04".repeat(32);
        assert_eq!(keys, blake3::hash(format!("{a}\n{b}\n").as_bytes()));
        assert_eq!(entries, blake3::hash(format!("{a}\t{c}\n{b}\t{d}\n").as_bytes()));
        assert!(stores.hashes(2).is_err());
        stores.add([2; 32], [5; 32]);
        assert!(stores.hashes(4).is_err());
    }
}
