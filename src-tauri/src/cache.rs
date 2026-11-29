use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TtlCacheStats {
    pub size: usize,
    pub max_entries: usize,
    pub hits: u64,
    pub misses: u64,
}

struct CacheEntry<V> {
    value: V,
    expires_at: Instant,
    last_access: u64,
}

struct TTLCacheInner<V> {
    entries: HashMap<String, CacheEntry<V>>,
    seq: u64,
    hits: u64,
    misses: u64,
}

/// Thread-safe bounded in-memory LRU cache with per-entry TTL expiration.
pub struct TTLCache<V: Clone> {
    max_entries: usize,
    default_ttl: Duration,
    inner: Mutex<TTLCacheInner<V>>,
}

impl<V: Clone> TTLCache<V> {
    pub fn new(max_entries: usize, default_ttl: Duration) -> Self {
        Self {
            max_entries: max_entries.max(1),
            default_ttl,
            inner: Mutex::new(TTLCacheInner {
                entries: HashMap::new(),
                seq: 0,
                hits: 0,
                misses: 0,
            }),
        }
    }

    pub fn get(&self, key: &str) -> Option<V> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        let expired = match guard.entries.get(key) {
            Some(entry) => now >= entry.expires_at,
            None => {
                guard.misses += 1;
                return None;
            }
        };

        if expired {
            guard.entries.remove(key);
            guard.misses += 1;
            return None;
        }

        guard.seq += 1;
        let next_seq = guard.seq;
        guard.hits += 1;
        if let Some(entry) = guard.entries.get_mut(key) {
            entry.last_access = next_seq;
            return Some(entry.value.clone());
        }
        None
    }

    pub fn set(&self, key: String, value: V) {
        self.set_with_ttl(key, value, self.default_ttl);
    }

    pub fn set_with_ttl(&self, key: String, value: V, ttl: Duration) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.seq += 1;
        let seq = guard.seq;
        let expires_at = Instant::now() + ttl.max(Duration::from_millis(1));
        guard.entries.insert(
            key,
            CacheEntry {
                value,
                expires_at,
                last_access: seq,
            },
        );

        while guard.entries.len() > self.max_entries {
            let oldest_key = guard
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_access)
                .map(|(k, _)| k.clone());
            if let Some(k) = oldest_key {
                guard.entries.remove(&k);
            } else {
                break;
            }
        }
    }

    pub fn delete(&self, key: &str) -> bool {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.entries.remove(key).is_some()
    }

    pub fn clear(&self) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.entries.clear();
    }

    pub fn stats(&self) -> TtlCacheStats {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        TtlCacheStats {
            size: guard.entries.len(),
            max_entries: self.max_entries,
            hits: guard.hits,
            misses: guard.misses,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiskCacheStats {
    pub files: usize,
    pub total_bytes: u64,
    pub max_bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClearCacheStats {
    pub deleted_files: usize,
    pub freed_bytes: u64,
}

fn is_temp_cache_name(name: &str) -> bool {
    name.ends_with(".part")
        || name.contains(".tmp")
        || name.contains(".frag.m4a")
        || name.contains(".fast.m4a")
        || name.contains(".raw.aac")
        || name.contains(".fix.m4a")
        || name.contains(".part.m4a")
}

/// Manages a bounded disk cache directory with LRU eviction and orphan temp cleanup.
pub struct DiskLRUCache {
    dir_path: PathBuf,
    max_bytes: u64,
    pruning: AtomicBool,
}

impl DiskLRUCache {
    pub fn new(dir_path: PathBuf, max_bytes: u64) -> Self {
        let cache = Self {
            dir_path,
            max_bytes,
            pruning: AtomicBool::new(false),
        };
        cache.ensure_ready();
        cache
    }

    pub fn dir_path(&self) -> &Path {
        &self.dir_path
    }

    pub fn ensure_ready(&self) {
        let _ = std::fs::create_dir_all(&self.dir_path);
        if let Ok(entries) = std::fs::read_dir(&self.dir_path) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                if is_temp_cache_name(&name) {
                    let _ = std::fs::remove_file(entry.path());
                }
            }
        }
    }

    pub fn file_path(&self, filename: &str) -> PathBuf {
        let safe_name = Path::new(filename)
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "cache.bin".to_string());
        self.dir_path.join(safe_name)
    }

    pub async fn touch(&self, path: &Path) {
        let owned = path.to_path_buf();
        let _ = tokio::task::spawn_blocking(move || {
            touch_modified_time(&owned);
        })
        .await;
    }

    pub async fn prune_if_needed(&self) {
        if self.pruning.swap(true, Ordering::SeqCst) {
            return;
        }
        let dir = self.dir_path.clone();
        let max_bytes = self.max_bytes;
        let _ = tokio::task::spawn_blocking(move || {
            let Ok(read_dir) = std::fs::read_dir(&dir) else {
                return;
            };

            struct EntryMeta {
                path: PathBuf,
                size: u64,
                mtime: SystemTime,
            }

            let mut entries = Vec::new();
            let mut total_bytes: u64 = 0;

            for item in read_dir.flatten() {
                let name = item.file_name().to_string_lossy().to_string();
                if is_temp_cache_name(&name) {
                    continue;
                }
                let path = item.path();
                let Ok(meta) = std::fs::metadata(&path) else {
                    continue;
                };
                if !meta.is_file() {
                    continue;
                }
                let size = meta.len();
                let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                total_bytes = total_bytes.saturating_add(size);
                entries.push(EntryMeta { path, size, mtime });
            }

            if total_bytes <= max_bytes {
                return;
            }

            let protect_after = SystemTime::now()
                .checked_sub(Duration::from_secs(60))
                .unwrap_or(SystemTime::UNIX_EPOCH);
            entries.sort_by_key(|e| e.mtime);

            let target_bytes = (max_bytes * 85) / 100;
            for item in entries {
                if total_bytes <= target_bytes {
                    break;
                }
                if item.mtime > protect_after {
                    continue;
                }
                if std::fs::remove_file(&item.path).is_ok() {
                    total_bytes = total_bytes.saturating_sub(item.size);
                }
            }
        })
        .await;
        self.pruning.store(false, Ordering::SeqCst);
    }

    pub async fn clear_all(&self, exclude_paths: &HashSet<PathBuf>) -> ClearCacheStats {
        let dir = self.dir_path.clone();
        let excluded = exclude_paths.clone();
        tokio::task::spawn_blocking(move || {
            let mut deleted_files = 0usize;
            let mut freed_bytes = 0u64;

            let Ok(read_dir) = std::fs::read_dir(&dir) else {
                return ClearCacheStats {
                    deleted_files: 0,
                    freed_bytes: 0,
                };
            };

            for item in read_dir.flatten() {
                let path = item.path();
                if excluded.contains(&path) {
                    continue;
                }
                let Ok(meta) = std::fs::metadata(&path) else {
                    continue;
                };
                if !meta.is_file() {
                    continue;
                }
                let size = meta.len();
                if std::fs::remove_file(&path).is_ok() {
                    deleted_files += 1;
                    freed_bytes = freed_bytes.saturating_add(size);
                }
            }

            ClearCacheStats {
                deleted_files,
                freed_bytes,
            }
        })
        .await
        .unwrap_or(ClearCacheStats {
            deleted_files: 0,
            freed_bytes: 0,
        })
    }

    pub async fn get_stats(&self) -> DiskCacheStats {
        let dir = self.dir_path.clone();
        let max_bytes = self.max_bytes;
        tokio::task::spawn_blocking(move || {
            let Ok(read_dir) = std::fs::read_dir(&dir) else {
                return DiskCacheStats {
                    files: 0,
                    total_bytes: 0,
                    max_bytes,
                };
            };

            let mut files = 0usize;
            let mut total_bytes = 0u64;
            for item in read_dir.flatten() {
                let name = item.file_name().to_string_lossy().to_string();
                if is_temp_cache_name(&name) {
                    continue;
                }
                let Ok(meta) = std::fs::metadata(item.path()) else {
                    continue;
                };
                if meta.is_file() {
                    total_bytes = total_bytes.saturating_add(meta.len());
                    files += 1;
                }
            }

            DiskCacheStats {
                files,
                total_bytes,
                max_bytes,
            }
        })
        .await
        .unwrap_or(DiskCacheStats {
            files: 0,
            total_bytes: 0,
            max_bytes,
        })
    }
}

fn touch_modified_time(path: &Path) {
    let times = std::fs::FileTimes::new().set_modified(SystemTime::now());
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_WRITE_ATTRIBUTES (0x0100) + FILE_SHARE_READ|WRITE|DELETE (7) avoids sharing conflict
        if let Ok(file) = std::fs::OpenOptions::new()
            .access_mode(0x0100)
            .share_mode(7)
            .open(path)
        {
            let _ = file.set_times(times);
        }
    }
    #[cfg(not(windows))]
    {
        if let Ok(file) = std::fs::File::open(path) {
            let _ = file.set_times(times);
        }
    }
}
