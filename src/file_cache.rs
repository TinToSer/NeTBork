//! Small shared in-memory cache for hot boot files (iPXE, wimboot, pxelinux, small kernels...).
//!
//! During a PXE boot storm every client asks TFTP for the same handful of files. Serving them
//! from one shared `Bytes` buffer turns thousands of tiny per-block disk reads into memcpys.
//! Entries are validated against the file's length + mtime on every lookup, so edits on disk are
//! picked up immediately, and a byte budget with LRU eviction bounds memory use.

use bytes::Bytes;
use dashmap::DashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

/// Total memory budget for cached boot files.
pub const BOOT_CACHE_BUDGET_BYTES: u64 = 256 * 1024 * 1024;
/// Files larger than this are streamed from disk instead of cached.
pub const BOOT_CACHE_MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;

struct CacheEntry {
    len: u64,
    mtime: Option<SystemTime>,
    data: Bytes,
    last_used: AtomicU64,
}

pub struct FileCache {
    entries: DashMap<PathBuf, CacheEntry>,
    used: AtomicU64,
    clock: AtomicU64,
    budget: u64,
    max_file: u64,
}

impl FileCache {
    pub fn new(budget: u64, max_file: u64) -> Self {
        Self {
            entries: DashMap::new(),
            used: AtomicU64::new(0),
            clock: AtomicU64::new(0),
            budget,
            max_file: max_file.min(budget),
        }
    }

    pub fn used_bytes(&self) -> u64 {
        self.used.load(Ordering::Relaxed)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Returns the file contents from cache (loading it on a miss), or `Ok(None)` when the file
    /// is too large to cache and should be streamed from disk instead.
    pub async fn get_or_load(&self, path: &Path) -> std::io::Result<Option<Bytes>> {
        let meta = tokio::fs::metadata(path).await?;
        let len = meta.len();
        if len > self.max_file {
            return Ok(None);
        }
        let mtime = meta.modified().ok();
        let tick = self.clock.fetch_add(1, Ordering::Relaxed);

        if let Some(entry) = self.entries.get(path) {
            if entry.len == len && entry.mtime == mtime {
                entry.last_used.store(tick, Ordering::Relaxed);
                return Ok(Some(entry.data.clone()));
            }
        }

        let data = Bytes::from(tokio::fs::read(path).await?);
        if data.len() as u64 != len {
            // File changed while reading; serve what we read but don't cache a torn copy.
            return Ok(Some(data));
        }

        if let Some(old) = self.entries.insert(
            path.to_path_buf(),
            CacheEntry {
                len,
                mtime,
                data: data.clone(),
                last_used: AtomicU64::new(tick),
            },
        ) {
            self.used.fetch_sub(old.len, Ordering::Relaxed);
        }
        self.used.fetch_add(len, Ordering::Relaxed);
        self.evict_if_needed(path);
        Ok(Some(data))
    }

    fn evict_if_needed(&self, keep: &Path) {
        if self.used.load(Ordering::Relaxed) <= self.budget {
            return;
        }
        let mut candidates: Vec<(u64, PathBuf)> = self
            .entries
            .iter()
            .filter(|e| e.key().as_path() != keep)
            .map(|e| (e.last_used.load(Ordering::Relaxed), e.key().clone()))
            .collect();
        candidates.sort_by_key(|(t, _)| *t);
        for (_, key) in candidates {
            if self.used.load(Ordering::Relaxed) <= self.budget {
                break;
            }
            if let Some((_, old)) = self.entries.remove(&key) {
                self.used.fetch_sub(old.len, Ordering::Relaxed);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn caches_validates_and_evicts() {
        let dir = std::env::temp_dir().join(format!("netbork-cache-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let a = dir.join("a.bin");
        let b = dir.join("b.bin");
        let big = dir.join("big.bin");
        std::fs::write(&a, vec![1u8; 600]).unwrap();
        std::fs::write(&b, vec![2u8; 600]).unwrap();
        std::fs::write(&big, vec![3u8; 2000]).unwrap();

        let cache = FileCache::new(1000, 1000);
        assert_eq!(cache.get_or_load(&a).await.unwrap().unwrap().len(), 600);
        assert_eq!(cache.len(), 1);
        // Too large to cache -> None (caller streams from disk)
        assert!(cache.get_or_load(&big).await.unwrap().is_none());
        // Loading b exceeds the 1000-byte budget, so the LRU entry (a) is evicted
        assert_eq!(cache.get_or_load(&b).await.unwrap().unwrap()[0], 2);
        assert_eq!(cache.len(), 1);
        assert!(cache.used_bytes() <= 1000);

        // A changed file on disk is detected via length/mtime and reloaded
        std::fs::write(&b, vec![9u8; 10]).unwrap();
        let fresh = cache.get_or_load(&b).await.unwrap().unwrap();
        assert_eq!(fresh.len(), 10);
        assert_eq!(fresh[0], 9);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
