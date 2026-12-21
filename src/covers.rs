//! Asynchronous cover art loader with RAM LRU and SQLite L2 cache (oldest-created FIFO eviction).

use anyhow::{Result, bail};
use cpui::Bitmap;
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::Semaphore;

use crate::bili::BiliClient;
use crate::models::is_allowed_cover_url;
use crate::storage::now_unix_secs;
use crate::wake::{WakeCallback, WakeSlot, new_wake_slot, notify_wake, set_wake_callback};

const FAILED_RETRY_TTL: Duration = Duration::from_secs(60);
const MAX_IN_MEMORY_COVERS: usize = 128;
const MAX_IN_MEMORY_HD_COVERS: usize = 16;
const COVER_THUMB_PX: u32 = 160;
const COVER_HD_MAX_PX: u32 = 640;
const MAX_CONCURRENT_COVER_FETCHES: usize = 4;
const MAX_CONCURRENT_COVER_DB_OPS: usize = 2;
const MAX_CONCURRENT_COVER_DECODES: usize = 2;
const MAX_PENDING_COVER_FETCHES: usize = 48;
const COVER_MAX_DECODE_DIMENSION: u32 = 4096;
const COVER_MAX_DECODE_ALLOC: u64 = 64 * 1024 * 1024;
const COVER_WAKE_BATCH_MS: u64 = 24;
/// Automatic size cap for the SQLite cover thumbnail database (`blm-data/cache/covers.db`);
/// oldest-created rows are evicted first.
const COVER_DB_MAX_BYTES: u64 = 64 * 1024 * 1024;
const COVER_DB_PRUNE_TARGET_BYTES: u64 = 56 * 1024 * 1024;
/// How long a failed cover download is remembered in SQLite so it is not re-requested after a
/// restart (RAM `failed` map only survives one session).
const COVER_MISS_TTL_SECS: i64 = 7 * 24 * 60 * 60;

struct CachedCover {
    bitmap: Bitmap,
    last_used: u64,
}

/// Outcome of an SQLite L2 lookup before any network request.
enum CoverDbLookup {
    /// A cached, decodable thumbnail.
    Hit(Bitmap),
    /// A recent download failure is recorded (negative cache) — skip the network.
    Miss,
    /// Nothing known; fall through to the network.
    Empty,
}

struct CoverCacheInner {
    entries: HashMap<String, CachedCover>,
    clock: u64,
}

/// Single-file SQLite L2 thumbnail cache (`blm-data/cache/covers.db`):
/// - Stores raw compressed WebP/JPEG bytes (~6-12 KB each) for instant offline / restart display.
/// - Read-only on cache hit (zero SSD writes while browsing cached lists).
/// - Capped at 64 MB with automatic oldest-first eviction + `incremental_vacuum`.
/// - SQLite page cache capped at 1 MB (`PRAGMA cache_size = -1024`) to keep RAM tiny.
struct CoverDb {
    conn: Mutex<Connection>,
    total_bytes: Arc<AtomicU64>,
    max_bytes: u64,
    prune_target_bytes: u64,
}

impl CoverDb {
    fn open(path: &Path, total_bytes: Arc<AtomicU64>) -> Option<Self> {
        Self::open_with_limits(
            path,
            total_bytes,
            COVER_DB_MAX_BYTES,
            COVER_DB_PRUNE_TARGET_BYTES,
        )
    }

    fn open_with_limits(
        path: &Path,
        total_bytes: Arc<AtomicU64>,
        max_bytes: u64,
        prune_target_bytes: u64,
    ) -> Option<Self> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).ok()?;
        }
        let conn = match Self::init_conn(path) {
            Ok(c) => c,
            // Only a genuinely corrupt/incompatible DB is safe to delete. A BUSY/CANTOPEN error
            // (e.g. another instance is vacuuming) must not unlink a live cache database.
            Err(err) if is_db_corruption(&err) => {
                remove_db_files(path);
                Self::init_conn(path).ok()?
            }
            Err(_) => return None,
        };
        let used: i64 = conn
            .query_row("SELECT COALESCE(SUM(size_bytes), 0) FROM covers", [], |r| {
                r.get(0)
            })
            .unwrap_or(0);
        total_bytes.store(used.max(0) as u64, Ordering::Relaxed);
        Some(Self {
            conn: Mutex::new(conn),
            total_bytes,
            max_bytes,
            prune_target_bytes,
        })
    }

    fn init_conn(path: &Path) -> rusqlite::Result<Connection> {
        let conn = Connection::open(path)?;
        conn.execute_batch(
            "PRAGMA busy_timeout = 2000;
             PRAGMA journal_mode = WAL;
             PRAGMA synchronous = OFF;
             PRAGMA auto_vacuum = INCREMENTAL;
             PRAGMA cache_size = -1024;
             PRAGMA temp_store = MEMORY;
             CREATE TABLE IF NOT EXISTS covers (
                 url        TEXT PRIMARY KEY NOT NULL,
                 bytes      BLOB NOT NULL,
                 size_bytes INTEGER NOT NULL,
                 created_at INTEGER NOT NULL
             );
             CREATE INDEX IF NOT EXISTS idx_covers_created_at ON covers(created_at);
             CREATE TABLE IF NOT EXISTS cover_misses (
                 url        TEXT PRIMARY KEY NOT NULL,
                 created_at INTEGER NOT NULL
             );
             CREATE INDEX IF NOT EXISTS idx_cover_misses_created_at ON cover_misses(created_at);",
        )?;
        Ok(conn)
    }

    fn get(&self, url: &str) -> Option<Vec<u8>> {
        let conn = self.conn.lock().ok()?;
        let mut stmt = conn
            .prepare_cached("SELECT bytes FROM covers WHERE url = ?1")
            .ok()?;
        stmt.query_row(params![url], |r| r.get::<_, Vec<u8>>(0))
            .optional()
            .ok()
            .flatten()
    }

    /// Whether `url` has a recorded recent download failure (negative cache).
    fn is_miss(&self, url: &str, ttl_secs: i64) -> bool {
        let Ok(conn) = self.conn.lock() else {
            return false;
        };
        let cutoff = now_unix_secs() as i64 - ttl_secs.max(0);
        conn.prepare_cached("SELECT 1 FROM cover_misses WHERE url = ?1 AND created_at >= ?2")
            .ok()
            .and_then(|mut s| {
                s.query_row(params![url, cutoff], |_| Ok(()))
                    .optional()
                    .ok()
            })
            .flatten()
            .is_some()
    }

    /// Persists a negative cache entry for `url`, pruning expired entries opportunistically.
    ///
    /// `gate` mirrors [`Self::put_gated`] so a failure that completes after a cache clear cannot
    /// reinsert a stale miss entry.
    fn record_miss(&self, url: &str, gate: Option<(u64, &AtomicU64)>) {
        let Ok(conn) = self.conn.lock() else {
            return;
        };
        if let Some((expected, epoch)) = gate
            && epoch.load(Ordering::SeqCst) != expected
        {
            return;
        }
        let now = now_unix_secs() as i64;
        let _ = conn
            .prepare_cached("DELETE FROM cover_misses WHERE created_at < ?1")
            .and_then(|mut s| s.execute(params![now - COVER_MISS_TTL_SECS]));
        let _ = conn
            .prepare_cached("INSERT OR REPLACE INTO cover_misses (url, created_at) VALUES (?1, ?2)")
            .and_then(|mut s| s.execute(params![url, now]));
    }

    #[cfg(test)]
    fn put(&self, url: &str, bytes: &[u8]) {
        self.put_gated(url, bytes, None);
    }

    fn put_gated(&self, url: &str, bytes: &[u8], gate: Option<(u64, &AtomicU64)>) {
        if bytes.is_empty() || bytes.len() > 2 * 1024 * 1024 {
            return;
        }
        let Ok(mut conn) = self.conn.lock() else {
            return;
        };
        // Check the cache-clear epoch under the connection lock so an in-flight fetch can never
        // reinsert an entry after a concurrent clear has finished.
        if let Some((expected, epoch)) = gate
            && epoch.load(Ordering::SeqCst) != expected
        {
            return;
        }
        let now = now_unix_secs() as i64;
        let size = bytes.len() as i64;
        let prev_size: i64 = conn
            .prepare_cached("SELECT size_bytes FROM covers WHERE url = ?1")
            .ok()
            .and_then(|mut s| s.query_row(params![url], |r| r.get(0)).optional().ok())
            .flatten()
            .unwrap_or(0);

        let inserted = conn
            .prepare_cached(
                "INSERT OR REPLACE INTO covers (url, bytes, size_bytes, created_at)
                 VALUES (?1, ?2, ?3, ?4)",
            )
            .and_then(|mut s| s.execute(params![url, bytes, size, now]));
        if inserted.is_err() {
            return;
        }
        // A successful download clears any negative-cache entry for this URL.
        let _ = conn
            .prepare_cached("DELETE FROM cover_misses WHERE url = ?1")
            .and_then(|mut s| s.execute(params![url]));

        let prev_total = self.total_bytes.load(Ordering::Relaxed);
        let mut next_total = prev_total
            .saturating_sub(prev_size.max(0) as u64)
            .saturating_add(bytes.len() as u64);

        if next_total > self.max_bytes {
            next_total = self.prune_locked(&mut conn, next_total);
        }
        self.total_bytes.store(next_total, Ordering::Relaxed);
    }

    fn prune_locked(&self, conn: &mut Connection, mut total: u64) -> u64 {
        while total > self.prune_target_bytes {
            let victims: Vec<(String, i64)> = {
                let Ok(mut stmt) = conn.prepare_cached(concat!(
                    "SELECT url, size_bytes FROM covers ",
                    "ORDER BY created_at ASC, rowid ASC LIMIT 256"
                )) else {
                    break;
                };
                let Ok(rows) =
                    stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
                else {
                    break;
                };
                rows.flatten().collect()
            };
            if victims.is_empty() {
                break;
            }

            let Ok(tx) = conn.transaction() else {
                break;
            };
            let mut deleted_bytes = 0u64;
            {
                let Ok(mut del_stmt) = tx.prepare_cached("DELETE FROM covers WHERE url = ?1")
                else {
                    break;
                };
                for (url, sz) in victims {
                    if total.saturating_sub(deleted_bytes) <= self.prune_target_bytes {
                        break;
                    }
                    if del_stmt.execute(params![url]).is_ok() {
                        deleted_bytes = deleted_bytes.saturating_add(sz.max(0) as u64);
                    }
                }
            }
            if tx.commit().is_err() || deleted_bytes == 0 {
                break;
            }
            total = total.saturating_sub(deleted_bytes);
        }
        // Reclaim all free pages so the file itself shrinks back under the cap, not just the
        // logical row total.
        let _ = conn.execute_batch("PRAGMA incremental_vacuum;");
        total
    }

    fn clear(&self) {
        if let Ok(conn) = self.conn.lock()
            && conn.execute("DELETE FROM covers", []).is_ok()
        {
            let _ = conn.execute("DELETE FROM cover_misses", []);
            let _ = conn.execute_batch("VACUUM;");
            self.total_bytes.store(0, Ordering::Relaxed);
        }
    }
}

fn is_db_corruption(err: &rusqlite::Error) -> bool {
    matches!(
        err.sqlite_error_code(),
        Some(rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase)
    )
}

fn remove_db_files(path: &Path) {
    let _ = fs::remove_file(path);
    for suffix in ["-journal", "-wal", "-shm"] {
        let mut sidecar = path.as_os_str().to_os_string();
        sidecar.push(suffix);
        let _ = fs::remove_file(PathBuf::from(sidecar));
    }
}

#[derive(Clone)]
struct CoverTier {
    cache: Arc<Mutex<CoverCacheInner>>,
    inflight: Arc<Mutex<HashSet<String>>>,
    failed: Arc<Mutex<HashMap<String, Instant>>>,
    clear_epoch: Arc<AtomicU64>,
    wake_pending: Arc<AtomicBool>,
    max_entries: usize,
    max_failed: usize,
}

impl CoverTier {
    fn new(
        max_entries: usize,
        max_failed: usize,
        clear_epoch: Arc<AtomicU64>,
        wake_pending: Arc<AtomicBool>,
    ) -> Self {
        Self {
            cache: Arc::new(Mutex::new(CoverCacheInner {
                entries: HashMap::new(),
                clock: 0,
            })),
            inflight: Arc::new(Mutex::new(HashSet::new())),
            failed: Arc::new(Mutex::new(HashMap::new())),
            clear_epoch,
            wake_pending,
            max_entries,
            max_failed,
        }
    }

    fn peek(&self, url: &str) -> Option<Bitmap> {
        peek_cover_lru(&self.cache, url)
    }

    fn is_recently_failed(&self, url: &str) -> bool {
        is_recently_failed(&self.failed, url)
    }

    fn is_inflight(&self, url: &str) -> bool {
        self.inflight
            .lock()
            .is_ok_and(|inflight| inflight.contains(url))
    }

    fn claim_inflight(&self, url: &str) -> bool {
        self.inflight.lock().is_ok_and(|mut inflight| {
            if inflight.contains(url) {
                false
            } else {
                inflight.insert(url.to_string());
                true
            }
        })
    }

    fn finish(
        &self,
        decoded: Result<Bitmap>,
        url_owned: String,
        inflight_guard: InflightGuard,
        wake: &WakeSlot,
        clear_epoch: u64,
    ) {
        match decoded {
            Ok(bmp) => {
                if let Ok(mut guard) = self.cache.lock()
                    && self.clear_epoch.load(Ordering::SeqCst) == clear_epoch
                {
                    if !guard.entries.contains_key(&url_owned) {
                        while guard.entries.len() >= self.max_entries {
                            if !evict_oldest_one(&mut guard.entries) {
                                break;
                            }
                        }
                    }
                    guard.clock = guard.clock.wrapping_add(1);
                    let tick = guard.clock;
                    guard.entries.insert(
                        url_owned,
                        CachedCover {
                            bitmap: bmp,
                            last_used: tick,
                        },
                    );
                }
            }
            Err(_) => {
                if let Ok(mut f) = self.failed.lock()
                    && self.clear_epoch.load(Ordering::SeqCst) == clear_epoch
                {
                    if f.len() >= self.max_failed
                        && let Some(oldest) = f
                            .iter()
                            .min_by_key(|(_, seen)| **seen)
                            .map(|(key, _)| key.clone())
                    {
                        f.remove(&oldest);
                    }
                    f.insert(url_owned, Instant::now());
                }
            }
        }
        drop(inflight_guard);
        // Notify on failures too so covers skipped while the pending queue was full get retried.
        notify_wake_batched(wake, &self.wake_pending);
    }

    fn clear(&self) {
        self.clear_epoch.fetch_add(1, Ordering::SeqCst);
        if let Ok(mut guard) = self.cache.lock() {
            guard.entries.clear();
        }
        if let Ok(mut guard) = self.failed.lock() {
            guard.clear();
        }
    }
}

/// Two-tier cover thumbnail cache:
/// - **L1 (RAM)**: 128-entry `160×160` decoded `Bitmap` LRU (~13 MB max RAM) for 0 ms UI rendering.
/// - **L2 (SQLite)**: Single-file `blm-data/cache/covers.db` (64 MB cap with oldest-created FIFO eviction, read-only on hit).
#[derive(Clone)]
pub struct CoverCache {
    bili: BiliClient,
    rt: tokio::runtime::Handle,
    db_path: PathBuf,
    db: Arc<OnceLock<Option<CoverDb>>>,
    db_bytes: Arc<AtomicU64>,
    thumb_tier: CoverTier,
    hd_tier: CoverTier,
    clear_epoch: Arc<AtomicU64>,
    semaphore: Arc<Semaphore>,
    db_semaphore: Arc<Semaphore>,
    decode_semaphore: Arc<Semaphore>,
    pending_fetches: Arc<AtomicUsize>,
    wake: WakeSlot,
}

impl CoverCache {
    pub fn new(bili: BiliClient, rt: tokio::runtime::Handle, db_path: PathBuf) -> Self {
        let db = Arc::new(OnceLock::new());
        let db_bytes = Arc::new(AtomicU64::new(0));

        // Open SQLite off the UI thread so startup never stalls
        let wake = new_wake_slot();
        let init_db = Arc::clone(&db);
        let init_bytes = Arc::clone(&db_bytes);
        let init_path = db_path.clone();
        let init_wake = Arc::clone(&wake);
        rt.spawn_blocking(move || {
            let _ = init_db.get_or_init(|| CoverDb::open(&init_path, init_bytes));
            notify_wake(&init_wake);
        });

        let clear_epoch = Arc::new(AtomicU64::new(0));
        let wake_pending = Arc::new(AtomicBool::new(false));
        Self {
            bili,
            rt,
            db_path,
            db,
            db_bytes,
            thumb_tier: CoverTier::new(
                MAX_IN_MEMORY_COVERS,
                512,
                Arc::clone(&clear_epoch),
                Arc::clone(&wake_pending),
            ),
            hd_tier: CoverTier::new(
                MAX_IN_MEMORY_HD_COVERS,
                128,
                Arc::clone(&clear_epoch),
                Arc::clone(&wake_pending),
            ),
            clear_epoch,
            semaphore: Arc::new(Semaphore::new(MAX_CONCURRENT_COVER_FETCHES)),
            db_semaphore: Arc::new(Semaphore::new(MAX_CONCURRENT_COVER_DB_OPS)),
            decode_semaphore: Arc::new(Semaphore::new(MAX_CONCURRENT_COVER_DECODES)),
            pending_fetches: Arc::new(AtomicUsize::new(0)),
            wake,
        }
    }

    pub fn set_wake_callback(&self, cb: WakeCallback) {
        set_wake_callback(&self.wake, cb);
    }

    pub fn disk_cache_bytes(&self) -> u64 {
        self.db_bytes.load(Ordering::Relaxed)
    }

    pub fn request_cover(&self, url: &str) -> Option<Bitmap> {
        if url.is_empty() {
            return None;
        }
        if let Some(bmp) = self.thumb_tier.peek(url) {
            return Some(bmp);
        }
        if self.thumb_tier.is_recently_failed(url) || self.thumb_tier.is_inflight(url) {
            return None;
        }
        if !is_allowed_cover_url(url) {
            return None;
        }
        let pending_guard = try_acquire_pending(&self.pending_fetches)?;
        if self.thumb_tier.claim_inflight(url) {
            let url_owned = url.to_string();
            let cache = self.clone();
            let tier = self.thumb_tier.clone();
            let wake = Arc::clone(&self.wake);
            let epoch = self.clear_epoch.load(Ordering::SeqCst);
            let guard = InflightGuard {
                set: Arc::clone(&tier.inflight),
                key: url_owned.clone(),
            };

            self.rt.spawn(async move {
                let _pending_guard = pending_guard;
                let decoded = fetch_or_load_bitmap(&cache, epoch, &url_owned).await;
                tier.finish(decoded, url_owned, guard, &wake, epoch);
            });
        }
        None
    }

    /// Fetches an aspect-preserving HD cover (up to 640px, kept in a 16-entry RAM LRU) for hero
    /// views like Now Playing and Video Detail. Returns any already-cached list thumbnail as a
    /// zero-cost fallback while loading without triggering a redundant 200px download.
    pub fn request_hd_cover(&self, url: &str) -> Option<Bitmap> {
        if url.is_empty() {
            return None;
        }
        if let Some(bmp) = self.hd_tier.peek(url) {
            return Some(bmp);
        }
        if self.hd_tier.is_inflight(url) {
            return self.thumb_tier.peek(url);
        }
        if self.hd_tier.is_recently_failed(url) {
            return self.thumb_tier.peek(url);
        }

        if !is_allowed_cover_url(url) {
            return None;
        }
        let Some(pending_guard) = try_acquire_pending(&self.pending_fetches) else {
            return self.thumb_tier.peek(url);
        };
        if self.hd_tier.claim_inflight(url) {
            let url_owned = url.to_string();
            let bili = self.bili.clone();
            let tier = self.hd_tier.clone();
            let semaphore = Arc::clone(&self.semaphore);
            let decode_semaphore = Arc::clone(&self.decode_semaphore);
            let wake = Arc::clone(&self.wake);
            let epoch = self.clear_epoch.load(Ordering::SeqCst);
            let guard = InflightGuard {
                set: Arc::clone(&tier.inflight),
                key: url_owned.clone(),
            };

            self.rt.spawn(async move {
                let _pending_guard = pending_guard;
                let decoded =
                    fetch_hd_bitmap(&bili, &url_owned, &semaphore, &decode_semaphore).await;
                tier.finish(decoded, url_owned, guard, &wake, epoch);
            });
        }

        self.thumb_tier.peek(url)
    }

    pub fn clear_memory(&self) {
        self.thumb_tier.clear();
        self.hd_tier.clear();
    }

    pub fn clear_disk_blocking(&self) {
        // Invalidate in-flight fetches started before this clear so they cannot repopulate the
        // database after it has been emptied.
        self.clear_epoch.fetch_add(1, Ordering::SeqCst);
        let db_opt = self
            .db
            .get_or_init(|| CoverDb::open(&self.db_path, Arc::clone(&self.db_bytes)));
        if let Some(db) = db_opt {
            db.clear();
        } else {
            self.db_bytes.store(0, Ordering::Relaxed);
        }
    }
}

fn peek_cover_lru(cache: &Mutex<CoverCacheInner>, url: &str) -> Option<Bitmap> {
    let mut guard = cache.lock().ok()?;
    guard.clock = guard.clock.wrapping_add(1);
    let tick = guard.clock;
    let entry = guard.entries.get_mut(url)?;
    entry.last_used = tick;
    Some(entry.bitmap.clone())
}

fn is_recently_failed(failed: &Mutex<HashMap<String, Instant>>, url: &str) -> bool {
    let Ok(mut guard) = failed.lock() else {
        return false;
    };
    let Some(&ts) = guard.get(url) else {
        return false;
    };
    if ts.elapsed() < FAILED_RETRY_TTL {
        true
    } else {
        guard.remove(url);
        false
    }
}

struct InflightGuard {
    set: Arc<Mutex<HashSet<String>>>,
    key: String,
}

impl Drop for InflightGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.set.lock() {
            guard.remove(&self.key);
        }
    }
}

struct PendingGuard {
    count: Arc<AtomicUsize>,
}

impl Drop for PendingGuard {
    fn drop(&mut self) {
        self.count.fetch_sub(1, Ordering::AcqRel);
    }
}

fn try_acquire_pending(count: &Arc<AtomicUsize>) -> Option<PendingGuard> {
    let mut current = count.load(Ordering::Relaxed);
    loop {
        if current >= MAX_PENDING_COVER_FETCHES {
            return None;
        }
        match count.compare_exchange_weak(current, current + 1, Ordering::AcqRel, Ordering::Relaxed)
        {
            Ok(_) => {
                return Some(PendingGuard {
                    count: Arc::clone(count),
                });
            }
            Err(next) => current = next,
        }
    }
}

/// Coalesce bursty cover completions into a single UI wakeup so scrolling a list does not send
/// one wake event per thumbnail.
fn notify_wake_batched(wake: &WakeSlot, pending: &Arc<AtomicBool>) {
    if pending.swap(true, Ordering::AcqRel) {
        return;
    }
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        pending.store(false, Ordering::Release);
        notify_wake(wake);
        return;
    };
    let wake = Arc::clone(wake);
    let pending = Arc::clone(pending);
    handle.spawn(async move {
        tokio::time::sleep(Duration::from_millis(COVER_WAKE_BATCH_MS)).await;
        pending.store(false, Ordering::Release);
        notify_wake(&wake);
    });
}

fn evict_oldest_one(entries: &mut HashMap<String, CachedCover>) -> bool {
    let Some(oldest) = entries
        .iter()
        .min_by_key(|(_, v)| v.last_used)
        .map(|(k, _)| k.clone())
    else {
        return false;
    };
    entries.remove(&oldest);
    true
}

fn image_to_bitmap(img: image::DynamicImage) -> Result<Bitmap> {
    let rgba = img.to_rgba8();
    let (w, h) = (rgba.width(), rgba.height());
    Bitmap::from_rgba(w, h, rgba.into_raw())
        .ok_or_else(|| anyhow::anyhow!("Failed to build cover Bitmap"))
}

fn hdslb_variant_url(url: &str, suffix: &str) -> String {
    let Ok(parsed) = reqwest::Url::parse(url) else {
        return url.to_string();
    };
    let Some(host) = parsed.host_str() else {
        return url.to_string();
    };
    let is_cdn = crate::models::is_allowed_cover_host(host);
    if !is_cdn || parsed.path().contains('@') {
        return url.to_string();
    }
    let mut parsed = parsed;
    let fragment = parsed.fragment().map(str::to_string);
    parsed.set_fragment(None);
    let base = parsed.as_str();
    let with_suffix = match base.split_once('?') {
        Some((path, query)) => format!("{path}{suffix}?{query}"),
        None => format!("{base}{suffix}"),
    };
    match fragment {
        Some(frag) => format!("{with_suffix}#{frag}"),
        None => with_suffix,
    }
}

fn decode_cover_image(bytes: &[u8]) -> Result<image::DynamicImage> {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(COVER_MAX_DECODE_DIMENSION);
    limits.max_image_height = Some(COVER_MAX_DECODE_DIMENSION);
    limits.max_alloc = Some(COVER_MAX_DECODE_ALLOC);
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format()?;
    reader.limits(limits);
    Ok(reader.decode()?)
}

fn decode_thumbnail(bytes: &[u8]) -> Result<Bitmap> {
    let dyn_img = decode_cover_image(bytes)?;
    image_to_bitmap(dyn_img.thumbnail(COVER_THUMB_PX, COVER_THUMB_PX))
}

fn decode_hd_cover(bytes: &[u8]) -> Result<Bitmap> {
    let dyn_img = decode_cover_image(bytes)?;
    let img = if dyn_img.width() > COVER_HD_MAX_PX || dyn_img.height() > COVER_HD_MAX_PX {
        dyn_img.resize(
            COVER_HD_MAX_PX,
            COVER_HD_MAX_PX,
            image::imageops::FilterType::Triangle,
        )
    } else {
        dyn_img
    };
    image_to_bitmap(img)
}

const COVER_HTTP_TIMEOUT: Duration = Duration::from_secs(12);
const MAX_THUMB_BYTES: u64 = 2 * 1024 * 1024;
const MAX_HD_BYTES: u64 = 8 * 1024 * 1024;

async fn fetch_cover_bytes(bili: &BiliClient, url: &str, max_bytes: u64) -> Result<Vec<u8>> {
    if !is_allowed_cover_url(url) {
        bail!("cover URL not allowed");
    }
    let resp = bili
        .cover_http()
        .get(url)
        .timeout(COVER_HTTP_TIMEOUT)
        .send()
        .await?;
    if !resp.status().is_success() {
        bail!("cover HTTP {}", resp.status());
    }
    let declared = resp.content_length().unwrap_or(0);
    if declared > max_bytes {
        bail!("cover too large");
    }
    // Stream the body so a chunked response cannot bypass the Content-Length check and buffer
    // unbounded data. Capacity is pre-sized from the declared length when available.
    let mut body = Vec::with_capacity(declared.min(max_bytes).min(64 * 1024) as usize);
    let mut resp = resp;
    while let Some(chunk) = resp.chunk().await? {
        if body.len() as u64 + chunk.len() as u64 > max_bytes {
            bail!("cover too large");
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// Whether a cover fetch error is permanent enough to negative-cache across restarts.
///
/// Transient failures (timeouts, DNS, connection reset, HTTP 408/429/5xx) must stay in the short
/// RAM-only retry window; caching them for days would hide covers long after the network recovers.
fn is_definitive_cover_failure(err: &anyhow::Error) -> bool {
    let msg = err.to_string();
    if msg.contains("cover too large") {
        return true;
    }
    if let Some(rest) = msg.split("cover HTTP ").nth(1)
        && let Some(code) = rest
            .split_whitespace()
            .next()
            .and_then(|c| c.parse::<u16>().ok())
    {
        return (400..500).contains(&code) && code != 408 && code != 429;
    }
    false
}

async fn fetch_hd_bitmap(
    bili: &BiliClient,
    url: &str,
    network_semaphore: &Arc<Semaphore>,
    decode_semaphore: &Arc<Semaphore>,
) -> Result<Bitmap> {
    // Width-only `@640w.webp` preserves original aspect ratio (1:1 album art & 16:9 video covers)
    let fetch_url = hdslb_variant_url(url, "@640w.webp");
    let bytes = {
        let _permit = network_semaphore.acquire().await.ok();
        fetch_cover_bytes(bili, &fetch_url, MAX_HD_BYTES).await?
    };
    let _decode_permit = decode_semaphore.acquire().await.ok();
    tokio::task::spawn_blocking(move || decode_hd_cover(&bytes)).await?
}

async fn fetch_or_load_bitmap(cache: &CoverCache, epoch: u64, url: &str) -> Result<Bitmap> {
    // 1. Check SQLite L2 cache BEFORE acquiring network semaphore permits (0 network, <1 ms).
    // Bounded by a dedicated DB semaphore so scrolling through hundreds of covers cannot queue
    // an unbounded number of blocking tasks. The startup task normally opens the DB first; if a
    // request arrives before that finishes, `get_or_init` waits for (or performs) the single
    // initialization here so the first screen cannot miss an already-cached batch.
    let cached = {
        let _decode_permit = cache.decode_semaphore.acquire().await.ok();
        let _db_permit = cache.db_semaphore.acquire().await.ok();
        let db_check = Arc::clone(&cache.db);
        let bytes_check = Arc::clone(&cache.db_bytes);
        let path_check = cache.db_path.clone();
        let key_check = url.to_string();
        tokio::task::spawn_blocking(move || -> CoverDbLookup {
            let Some(db) = db_check
                .get_or_init(|| CoverDb::open(&path_check, bytes_check))
                .as_ref()
            else {
                return CoverDbLookup::Empty;
            };
            if let Some(raw) = db.get(&key_check)
                && let Ok(bmp) = decode_thumbnail(&raw)
            {
                return CoverDbLookup::Hit(bmp);
            }
            if db.is_miss(&key_check, COVER_MISS_TTL_SECS) {
                CoverDbLookup::Miss
            } else {
                CoverDbLookup::Empty
            }
        })
        .await
        .unwrap_or(CoverDbLookup::Empty)
    };

    match cached {
        CoverDbLookup::Hit(bmp) => return Ok(bmp),
        // A recent failure is cached on disk: skip the network entirely across restarts too.
        CoverDbLookup::Miss => bail!("cover cached miss"),
        CoverDbLookup::Empty => {}
    }

    // 2. Network fetch from Bilibili CDN (compact 200x200 WebP), bounded by semaphore
    let permit = cache.semaphore.acquire().await.ok();
    let fetch_url = hdslb_variant_url(url, "@200w_200h_1c.webp");
    let fetch_result = fetch_cover_bytes(&cache.bili, &fetch_url, MAX_THUMB_BYTES).await;
    drop(permit);
    let bytes = match fetch_result {
        Ok(bytes) => bytes,
        Err(err) => {
            // Only remember *definitive* failures (e.g. HTTP 4xx, oversized) so a transient outage
            // or CDN 5xx does not suppress this cover for days after the network recovers.
            if is_definitive_cover_failure(&err) {
                let _db_permit = cache.db_semaphore.acquire().await.ok();
                let db_miss = Arc::clone(&cache.db);
                let bytes_miss = Arc::clone(&cache.db_bytes);
                let path_miss = cache.db_path.clone();
                let key_miss = url.to_string();
                let epoch_gate = Arc::clone(&cache.clear_epoch);
                let _ = tokio::task::spawn_blocking(move || {
                    if let Some(db) = db_miss
                        .get_or_init(|| CoverDb::open(&path_miss, bytes_miss))
                        .as_ref()
                    {
                        db.record_miss(&key_miss, Some((epoch, &epoch_gate)));
                    }
                })
                .await;
            }
            return Err(err);
        }
    };

    // 3. Decode into an L1 Bitmap and persist the compressed bytes to SQLite L2.
    let _decode_permit = cache.decode_semaphore.acquire().await.ok();
    let _db_permit = cache.db_semaphore.acquire().await.ok();
    let db_put = Arc::clone(&cache.db);
    let bytes_put = Arc::clone(&cache.db_bytes);
    let path_put = cache.db_path.clone();
    let key_put = url.to_string();
    let epoch_gate = Arc::clone(&cache.clear_epoch);
    tokio::task::spawn_blocking(move || -> Result<Bitmap> {
        let bmp = decode_thumbnail(&bytes)?;
        if let Some(db) = db_put
            .get_or_init(|| CoverDb::open(&path_put, bytes_put))
            .as_ref()
        {
            db.put_gated(&key_put, &bytes, Some((epoch, &epoch_gate)));
        }
        Ok(bmp)
    })
    .await?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_fetch_cover_bytes_rejects_untrusted_urls_before_network() {
        let bili = BiliClient::new(HashMap::new()).expect("client init");
        for url in [
            "http://127.0.0.1:1/cover.jpg",
            "https://example.com/cover.jpg",
            "file:///etc/passwd",
        ] {
            let err = fetch_cover_bytes(&bili, url, MAX_THUMB_BYTES)
                .await
                .expect_err("untrusted URL should be rejected");
            assert!(
                err.to_string().contains("not allowed"),
                "unexpected error for {url}: {err}"
            );
        }
    }

    #[test]
    fn test_evict_oldest_one_preserves_recent() {
        let bmp = Bitmap::from_rgba(2, 2, vec![255; 16]).expect("valid 2x2 bitmap");
        let mut map = HashMap::new();
        for i in 0..8u64 {
            map.insert(
                format!("k{i}"),
                CachedCover {
                    bitmap: bmp.clone(),
                    last_used: i * 10,
                },
            );
        }
        assert!(evict_oldest_one(&mut map));
        assert_eq!(map.len(), 7);
        assert!(!map.contains_key("k0"));
        assert!(map.contains_key("k1"));
        assert!(map.contains_key("k7"));
        assert!(!evict_oldest_one(&mut HashMap::new()));
    }

    #[test]
    fn test_is_definitive_cover_failure() {
        use anyhow::anyhow;
        assert!(is_definitive_cover_failure(&anyhow!(
            "cover HTTP 404 Not Found"
        )));
        assert!(is_definitive_cover_failure(&anyhow!("cover HTTP 410 Gone")));
        assert!(is_definitive_cover_failure(&anyhow!("cover too large")));
        assert!(!is_definitive_cover_failure(&anyhow!(
            "cover HTTP 503 Service Unavailable"
        )));
        assert!(!is_definitive_cover_failure(&anyhow!(
            "cover HTTP 429 Too Many Requests"
        )));
        assert!(!is_definitive_cover_failure(&anyhow!(
            "error sending request for url"
        )));
    }

    #[test]
    fn test_cover_db_negative_cache() {
        let dir = std::env::temp_dir().join(format!(
            "blm_cover_miss_test_{}_{}",
            now_unix_secs(),
            std::process::id()
        ));
        let db_path = dir.join("covers.db");
        let counter = Arc::new(AtomicU64::new(0));
        {
            let db = CoverDb::open_with_limits(&db_path, Arc::clone(&counter), 5000, 3000)
                .expect("open cover db");
            assert!(!db.is_miss("https://img/bad.webp", COVER_MISS_TTL_SECS));
            db.record_miss("https://img/bad.webp", None);
            assert!(db.is_miss("https://img/bad.webp", COVER_MISS_TTL_SECS));
            // A successful download clears the negative entry.
            db.put("https://img/bad.webp", &[9u8; 100]);
            assert!(!db.is_miss("https://img/bad.webp", COVER_MISS_TTL_SECS));
            // Clearing the cache also drops negative entries.
            db.record_miss("https://img/bad2.webp", None);
            db.clear();
            assert!(!db.is_miss("https://img/bad2.webp", COVER_MISS_TTL_SECS));
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_cover_db_roundtrip_lru_prune_and_clear() {
        let dir = std::env::temp_dir().join(format!("blm_cover_db_test_{}", now_unix_secs()));
        let db_path = dir.join("covers.db");
        let counter = Arc::new(AtomicU64::new(0));

        {
            let db = CoverDb::open_with_limits(&db_path, Arc::clone(&counter), 5000, 3000)
                .expect("open cover db");
            db.put("https://img/1.webp", &[1u8; 2000]);
            db.put("https://img/2.webp", &[2u8; 2000]);
            assert_eq!(counter.load(Ordering::Relaxed), 4000);
            assert_eq!(db.get("https://img/1.webp").unwrap().len(), 2000);

            // Adding a 3rd entry exceeds 5000 cap -> prunes down to <= 3000
            db.put("https://img/3.webp", &[3u8; 2000]);
            assert!(counter.load(Ordering::Relaxed) <= 4000);
            assert!(db.get("https://img/3.webp").is_some());
        }

        // Reopen persisted DB and verify data survived & clear resets to 0
        let counter2 = Arc::new(AtomicU64::new(0));
        {
            let db = CoverDb::open_with_limits(&db_path, Arc::clone(&counter2), 5000, 3000)
                .expect("reopen cover db");
            assert!(counter2.load(Ordering::Relaxed) >= 2000);
            assert!(db.get("https://img/3.webp").is_some());
            db.clear();
            assert_eq!(counter2.load(Ordering::Relaxed), 0);
            assert!(db.get("https://img/3.webp").is_none());
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_hdslb_variant_url_preserves_query_params() {
        assert_eq!(
            hdslb_variant_url("https://i0.hdslb.com/bfs/archive/a.jpg", "@200w.webp"),
            "https://i0.hdslb.com/bfs/archive/a.jpg@200w.webp"
        );
        assert_eq!(
            hdslb_variant_url(
                "https://i0.hdslb.com/bfs/archive/a.jpg?auth=123",
                "@640w.webp"
            ),
            "https://i0.hdslb.com/bfs/archive/a.jpg@640w.webp?auth=123"
        );
        assert_eq!(
            hdslb_variant_url(
                "https://i0.hdslb.com/bfs/archive/a.jpg@200w.webp?auth=123",
                "@640w.webp"
            ),
            "https://i0.hdslb.com/bfs/archive/a.jpg@200w.webp?auth=123"
        );
        assert_eq!(
            hdslb_variant_url("https://BILIIMG.COM/bfs/a.jpg", "@640w.webp"),
            "https://biliimg.com/bfs/a.jpg@640w.webp"
        );
        assert_eq!(
            hdslb_variant_url("https://evil-hdslb.com/a.jpg", "@640w.webp"),
            "https://evil-hdslb.com/a.jpg"
        );
        assert_eq!(
            hdslb_variant_url("https://i0.hdslb.com/bfs/a.jpg?auth=1#frag", "@640w.webp"),
            "https://i0.hdslb.com/bfs/a.jpg@640w.webp?auth=1#frag"
        );
    }
}
