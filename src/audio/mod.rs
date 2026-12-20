//! Audio playback engine: progressive HTTP streaming, Symphonia decoding, and Rodio output.

pub mod eq;

use anyhow::{Context, Result, bail};
use cpui::t;
use eq::{EqConfig, EqProcessor};
use reqwest::StatusCode;
use reqwest::header::{CONTENT_RANGE, RANGE};
use rodio::{DeviceSinkBuilder, MixerDeviceSink, Player, Source};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::num::{NonZeroU16, NonZeroU32};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};
use symphonia::core::codecs::CodecParameters;
use symphonia::core::codecs::audio::{AudioDecoder, AudioDecoderOptions};
use symphonia::core::errors::Error as SymphError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo, TrackType};
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::units::{Time, TimeBase};
use tokio::sync::Notify;

use crate::bili::BiliClient;
use crate::bili::api::AudioStreamInfo;
use crate::models::AudioQuality;
use crate::storage::now_unix_secs;
use crate::wake::{WakeCallback, WakeSlot, new_wake_slot, notify_wake, set_wake_callback};

/// HTTP Range chunk size (256 KB), bounded sliding window (8 chunks = 2 MB max RAM), and
/// ahead prefetch.
const RANGE_CHUNK_SIZE: u64 = 256 * 1024;
const RANGE_MAX_CACHED_CHUNKS: usize = 8;
const RANGE_PREFETCH_AHEAD: u64 = 2;
/// Extra read-side retries for a chunk whose prefetch failed transiently. `fetch_range_bytes`
/// already retries at the HTTP level; this recovers from a chunk that still failed once.
const RANGE_CHUNK_READ_RETRIES: u8 = 1;
/// Bootstrap threshold for fast single-GET progressive playback (~48 KB).
const STREAM_BOOTSTRAP_BYTES: usize = 48 * 1024;
/// Files up to 20 MB stream over one continuous GET socket (zero Range round-trips); larger
/// files use RangeStream.
const PROGRESSIVE_DIRECT_MAX_BYTES: u64 = 20 * 1024 * 1024;
const CDN_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_PREALLOC_BYTES: usize = 20 * 1024 * 1024;
const MAX_MEMORY_STREAM_BYTES: usize = 64 * 1024 * 1024;
/// Shared playback progress polling/repaint cadence for smooth progress bars at low CPU wakeups.
pub(crate) const PLAYBACK_PROGRESS_INTERVAL: Duration = Duration::from_millis(180);

static DOWNLOAD_PART_SEQ: AtomicU64 = AtomicU64::new(1);
/// Serializes final filename selection and rename so two concurrent downloads cannot pick the
/// same destination between the `exists()` probe and the atomic commit.
static DOWNLOAD_COMMIT_LOCK: Mutex<()> = Mutex::new(());

/// Cooperative cancellation handle for a background download. Cloneable so the UI can keep one
/// handle while the worker task owns another; [`cancel`](Self::cancel) is idempotent.
#[derive(Clone)]
pub struct DownloadCancel {
    flag: Arc<AtomicBool>,
    notify: Arc<Notify>,
    last_activity: Arc<Mutex<Instant>>,
}

impl Default for DownloadCancel {
    fn default() -> Self {
        Self::new()
    }
}

impl DownloadCancel {
    pub fn new() -> Self {
        Self {
            flag: Arc::new(AtomicBool::new(false)),
            notify: Arc::new(Notify::new()),
            last_activity: Arc::new(Mutex::new(Instant::now())),
        }
    }

    /// Requests cancellation; a worker blocked on a chunk read wakes up promptly.
    pub fn cancel(&self) {
        self.flag.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
    }

    pub fn is_cancelled(&self) -> bool {
        self.flag.load(Ordering::SeqCst)
    }

    /// Records download progress so the stale-download reaper does not cancel slow active
    /// transfers.
    pub fn touch(&self) {
        if let Ok(mut guard) = self.last_activity.lock() {
            *guard = Instant::now();
        }
    }

    #[must_use]
    pub fn elapsed_since_activity(&self) -> Duration {
        self.last_activity
            .lock()
            .map(|guard| guard.elapsed())
            .unwrap_or_default()
    }

    /// Resolves once cancellation is requested (returns immediately if already cancelled).
    pub(crate) async fn cancelled(&self) {
        let notified = self.notify.notified();
        tokio::pin!(notified);
        // Register the waiter before re-checking the flag so a cancel between the two cannot be
        // lost (see tokio `Notify::notified().enable()`).
        notified.as_mut().enable();
        if self.is_cancelled() {
            return;
        }
        notified.await;
    }
}

fn record_stream_error(slot: &Mutex<Option<String>>, msg: impl Into<String>) {
    if let Ok(mut guard) = slot.lock()
        && guard.is_none()
    {
        *guard = Some(msg.into());
    }
}

/// Converts a float second count to [`Duration`] without panicking on huge or non-finite values
/// coming from caller input or corrupt container metadata.
fn duration_from_secs_clamped(secs: f64) -> Duration {
    if !secs.is_finite() || secs <= 0.0 {
        Duration::ZERO
    } else {
        Duration::try_from_secs_f64(secs).unwrap_or(Duration::MAX)
    }
}

struct RangeCacheInner {
    chunks: HashMap<u64, (Arc<Vec<u8>>, u64)>,
    inflight: HashSet<u64>,
    failed: HashMap<u64, String>,
    pinned_chunk: Option<u64>,
    seq: u64,
    cancelled: bool,
}

/// True HTTP Range sliding-window streaming source:
/// - **0 bytes written to disk** (never saves full songs into cache folders).
/// - **<= 2 MB RAM total** even for 50 MB Hi-Res FLAC (8 × 256 KB LRU window, chunk 0 pinned).
/// - **Instant random seek** directly to any offset via `Range: bytes=start-end`.
/// - **2-chunk background read-ahead** for gapless sequential playback.
struct RangeStream {
    bili: BiliClient,
    rt: tokio::runtime::Handle,
    url: String,
    total_len: u64,
    shared: Arc<(Mutex<RangeCacheInner>, Condvar)>,
    cancel_notify: Arc<Notify>,
    fetch_tasks: Mutex<Vec<tokio::task::JoinHandle<()>>>,
}

impl RangeStream {
    fn new(
        bili: BiliClient,
        rt: tokio::runtime::Handle,
        url: String,
        total_len: u64,
        first_chunk: Vec<u8>,
    ) -> Self {
        let mut chunks = HashMap::with_capacity(RANGE_MAX_CACHED_CHUNKS);
        chunks.insert(0, (Arc::new(first_chunk), 1));
        let rs = Self {
            bili,
            rt,
            url,
            total_len,
            shared: Arc::new((
                Mutex::new(RangeCacheInner {
                    chunks,
                    inflight: HashSet::new(),
                    failed: HashMap::new(),
                    pinned_chunk: None,
                    seq: 1,
                    cancelled: false,
                }),
                Condvar::new(),
            )),
            cancel_notify: Arc::new(Notify::new()),
            fetch_tasks: Mutex::new(Vec::new()),
        };
        let to_prefetch: Vec<u64> = {
            if let Ok(mut st) = rs.shared.0.lock() {
                (1..=RANGE_PREFETCH_AHEAD)
                    .filter(|&idx| rs.claim_fetch_locked(&mut st, idx))
                    .collect()
            } else {
                Vec::new()
            }
        };
        for idx in to_prefetch {
            rs.spawn_chunk_fetch(idx);
        }
        rs
    }

    fn total_chunks(&self) -> u64 {
        self.total_len.div_ceil(RANGE_CHUNK_SIZE)
    }

    fn claim_fetch_locked(&self, st: &mut RangeCacheInner, chunk_idx: u64) -> bool {
        if chunk_idx >= self.total_chunks()
            || chunk_idx
                .checked_mul(RANGE_CHUNK_SIZE)
                .is_none_or(|start| start >= self.total_len)
            || st.cancelled
            || st.chunks.contains_key(&chunk_idx)
            || st.inflight.contains(&chunk_idx)
        {
            return false;
        }
        st.failed.remove(&chunk_idx);
        st.inflight.insert(chunk_idx);
        true
    }

    fn spawn_chunk_fetch(&self, chunk_idx: u64) {
        let start = chunk_idx.saturating_mul(RANGE_CHUNK_SIZE);
        let end = start
            .saturating_add(RANGE_CHUNK_SIZE - 1)
            .min(self.total_len.saturating_sub(1));
        let bili = self.bili.clone();
        let url = self.url.clone();
        let shared = Arc::clone(&self.shared);
        let cancel_notify = Arc::clone(&self.cancel_notify);

        let handle = self.rt.spawn(async move {
            let result =
                fetch_range_bytes(&bili, &url, start, end, Some(&shared), Some(&cancel_notify))
                    .await;
            let (lock, cv) = &*shared;
            if let Ok(mut st) = lock.lock() {
                st.inflight.remove(&chunk_idx);
                if !st.cancelled {
                    match result {
                        Ok(bytes) => {
                            st.seq = st.seq.wrapping_add(1);
                            let seq = st.seq;
                            st.chunks.insert(chunk_idx, (Arc::new(bytes), seq));
                            while st.chunks.len() > RANGE_MAX_CACHED_CHUNKS {
                                let pinned = st.pinned_chunk;
                                let Some(oldest) = st
                                    .chunks
                                    .iter()
                                    .filter(|(k, _)| **k != 0 && Some(**k) != pinned)
                                    .min_by_key(|(_, (_, s))| *s)
                                    .map(|(k, _)| *k)
                                else {
                                    break;
                                };
                                st.chunks.remove(&oldest);
                            }
                            st.failed.remove(&chunk_idx);
                        }
                        Err(e) => {
                            if st.failed.len() >= 16 {
                                st.failed.clear();
                            }
                            st.failed.insert(chunk_idx, e.to_string());
                        }
                    }
                }
                cv.notify_all();
            }
        });
        if let Ok(mut tasks) = self.fetch_tasks.lock() {
            tasks.retain(|task| !task.is_finished());
            tasks.push(handle);
        }
    }

    fn abort_fetches(&self) {
        if let Ok(mut tasks) = self.fetch_tasks.lock() {
            for task in tasks.drain(..) {
                task.abort();
            }
        }
    }

    fn read_at(&self, pos: u64, out: &mut [u8]) -> io::Result<usize> {
        if pos >= self.total_len || out.is_empty() {
            return Ok(0);
        }
        let chunk_idx = pos / RANGE_CHUNK_SIZE;
        let offset = (pos % RANGE_CHUNK_SIZE) as usize;

        let mut prefetch_to_spawn = [None; RANGE_PREFETCH_AHEAD as usize];
        let mut fetch_retries: u8 = 0;
        let chunk = {
            let (lock, cv) = &*self.shared;
            let mut st = lock
                .lock()
                .map_err(|_| io::Error::other("range stream lock poisoned"))?;
            st.pinned_chunk = Some(chunk_idx);
            let deadline = Instant::now() + Duration::from_secs(45);
            let found = loop {
                if st.cancelled {
                    st.pinned_chunk = None;
                    return Ok(0);
                }
                let next_seq = st.seq.wrapping_add(1);
                if let Some((data, seq)) = st.chunks.get_mut(&chunk_idx) {
                    let cloned = Arc::clone(data);
                    *seq = next_seq;
                    st.seq = next_seq;
                    for (slot, ahead) in prefetch_to_spawn.iter_mut().zip(1..=RANGE_PREFETCH_AHEAD)
                    {
                        let target = chunk_idx + ahead;
                        if self.claim_fetch_locked(&mut st, target) {
                            *slot = Some(target);
                        }
                    }
                    break cloned;
                }
                if !st.inflight.contains(&chunk_idx) {
                    if st.failed.contains_key(&chunk_idx)
                        && fetch_retries >= RANGE_CHUNK_READ_RETRIES
                        && let Some(msg) = st.failed.remove(&chunk_idx)
                    {
                        st.pinned_chunk = None;
                        return Err(io::Error::other(msg));
                    }
                    if st.failed.contains_key(&chunk_idx) {
                        fetch_retries = fetch_retries.saturating_add(1);
                    }
                    // Chunk not yet requested, evicted before pinning, or retrying a transient
                    // fetch failure: request it now (claim clears any failed marker).
                    if self.claim_fetch_locked(&mut st, chunk_idx) {
                        drop(st);
                        self.spawn_chunk_fetch(chunk_idx);
                        st = match lock.lock() {
                            Ok(guard) => guard,
                            Err(poisoned) => {
                                poisoned.into_inner().pinned_chunk = None;
                                return Err(io::Error::other("range stream lock poisoned"));
                            }
                        };
                        st.pinned_chunk = Some(chunk_idx);
                        continue;
                    }
                }
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    st.pinned_chunk = None;
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "audio range chunk timed out",
                    ));
                }
                let (guard, wait_res) = match cv.wait_timeout(st, remaining) {
                    Ok(pair) => pair,
                    Err(poisoned) => {
                        poisoned.into_inner().0.pinned_chunk = None;
                        return Err(io::Error::other("range stream condvar poisoned"));
                    }
                };
                st = guard;
                if st.cancelled {
                    st.pinned_chunk = None;
                    return Ok(0);
                }
                if wait_res.timed_out() && !st.chunks.contains_key(&chunk_idx) {
                    st.pinned_chunk = None;
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "audio range chunk timed out",
                    ));
                }
            };
            st.pinned_chunk = None;
            found
        };

        for idx in prefetch_to_spawn.into_iter().flatten() {
            self.spawn_chunk_fetch(idx);
        }

        if offset >= chunk.len() {
            let chunk_start = chunk_idx * RANGE_CHUNK_SIZE;
            if chunk_start + (chunk.len() as u64) < self.total_len {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "truncated audio range chunk",
                ));
            }
            return Ok(0);
        }
        let n = (chunk.len() - offset).min(out.len());
        out[..n].copy_from_slice(&chunk[offset..offset + n]);
        Ok(n)
    }
}

impl Drop for RangeStream {
    fn drop(&mut self) {
        cancel_condvar(&self.shared, |st| {
            st.cancelled = true;
            st.chunks.clear();
            st.chunks.shrink_to_fit();
        });
        // `notify_waiters` wakes fetch tasks already parked on `notified()`, while
        // `notify_one` leaves a permit behind for tasks that register just after the
        // cancellation flag is set; aborting handles also guarantees pending HTTP requests stop.
        self.cancel_notify.notify_waiters();
        self.cancel_notify.notify_one();
        self.abort_fetches();
    }
}

fn cdn_get(bili: &BiliClient, url: &str, range: Option<&str>) -> reqwest::RequestBuilder {
    let mut req = bili.http().get(url);
    if let Some(r) = range {
        req = req.header(RANGE, r);
    }
    req
}

async fn fetch_range_bytes(
    bili: &BiliClient,
    url: &str,
    start: u64,
    end: u64,
    cancel_watch: Option<&Arc<(Mutex<RangeCacheInner>, Condvar)>>,
    cancel_notify: Option<&Arc<Notify>>,
) -> Result<Vec<u8>> {
    let expected = (end.saturating_sub(start) + 1) as usize;
    let mut collected = Vec::with_capacity(expected);
    let mut cursor = start;
    let is_cancelled = || cancel_watch.is_some_and(|w| w.0.lock().is_ok_and(|g| g.cancelled));

    while cursor <= end {
        if is_cancelled() {
            bail!("{}", t!("err-audio-stream-cancelled"));
        }
        let mut got_part = false;
        let mut last_err = None;
        let range_hdr = format!("bytes={cursor}-{end}");
        for attempt in 0..2 {
            if is_cancelled() {
                bail!("{}", t!("err-audio-stream-cancelled"));
            }
            let req_fut = tokio::time::timeout(
                Duration::from_secs(8),
                cdn_get(bili, url, Some(&range_hdr)).send(),
            );
            let send_res = if let Some(notify) = cancel_notify {
                tokio::select! {
                    biased;
                    _ = notify.notified() => bail!("{}", t!("err-audio-stream-cancelled")),
                    r = req_fut => r,
                }
            } else {
                req_fut.await
            };
            match send_res {
                Ok(Ok(resp)) if resp.status() == StatusCode::PARTIAL_CONTENT => {
                    let bounds = resp
                        .headers()
                        .get(CONTENT_RANGE)
                        .and_then(|v| v.to_str().ok())
                        .and_then(parse_content_range_bounds)
                        .filter(|(s, e, _)| *s == cursor && *e >= *s && *e <= end);
                    if let Some((_, body_end, _)) = bounds {
                        let max_len = (body_end - cursor + 1) as usize;
                        let bytes_fut = tokio::time::timeout(
                            Duration::from_secs(12),
                            read_body_limited(resp, max_len),
                        );
                        let body_res = if let Some(notify) = cancel_notify {
                            tokio::select! {
                                biased;
                                _ = notify.notified() => bail!("{}", t!("err-audio-stream-cancelled")),
                                r = bytes_fut => r,
                            }
                        } else {
                            bytes_fut.await
                        };
                        match body_res {
                            Ok(Ok(bytes)) if !bytes.is_empty() => {
                                collected.extend_from_slice(&bytes);
                                cursor += bytes.len() as u64;
                                got_part = true;
                                break;
                            }
                            Ok(Ok(_)) => {
                                last_err = Some(anyhow::anyhow!("{}", t!("err-audio-chunk-empty")));
                            }
                            Ok(Err(e)) => {
                                last_err = Some(e);
                            }
                            Err(_) => {
                                last_err =
                                    Some(anyhow::anyhow!("{}", t!("err-audio-range-read-timeout")));
                            }
                        }
                    } else {
                        last_err = Some(anyhow::anyhow!("{}", t!("err-audio-range-invalid")));
                    }
                }
                Ok(Ok(resp)) => {
                    let status = resp.status().to_string();
                    last_err = Some(anyhow::anyhow!(
                        "{}",
                        t!("err-audio-cdn-http", status = status.as_str())
                    ));
                }
                Ok(Err(e)) => {
                    last_err = Some(e.into());
                }
                Err(_) => {
                    last_err = Some(anyhow::anyhow!("{}", t!("err-audio-connect-timeout")));
                }
            }
            if attempt == 0 && !is_cancelled() {
                let backoff = tokio::time::sleep(Duration::from_millis(120));
                if let Some(notify) = cancel_notify {
                    tokio::select! {
                        biased;
                        _ = notify.notified() => bail!("{}", t!("err-audio-stream-cancelled")),
                        _ = backoff => {}
                    }
                } else {
                    backoff.await;
                }
            }
        }
        if !got_part {
            return Err(
                last_err.unwrap_or_else(|| anyhow::anyhow!("{}", t!("err-audio-chunk-fetch")))
            );
        }
    }
    Ok(collected)
}

/// Parses total byte length from an HTTP `Content-Range` header (e.g. `bytes 0-262143/4567890`).
pub fn parse_content_range_total(header: &str) -> Option<u64> {
    let (_, total_str) = header.trim().rsplit_once('/')?;
    if total_str == "*" {
        return None;
    }
    total_str.trim().parse::<u64>().ok().filter(|&n| n > 0)
}

/// Parses the start/end byte offsets (and optional total) from a `Content-Range` header.
pub fn parse_content_range_bounds(header: &str) -> Option<(u64, u64, Option<u64>)> {
    let rest = header.trim().strip_prefix("bytes")?.trim_start();
    let (range, total) = rest.split_once('/')?;
    let (start, end) = range.trim().split_once('-')?;
    let start = start.trim().parse::<u64>().ok()?;
    let end = end.trim().parse::<u64>().ok()?;
    let total = match total.trim() {
        "*" => None,
        t => Some(t.parse::<u64>().ok()?),
    };
    (start <= end).then_some((start, end, total))
}

/// Reads at most `max_len` bytes from a streaming response body, stopping early once the cap is
/// reached so an oversized/full-file response can never blow the bounded Range cache window.
async fn read_body_limited(mut resp: reqwest::Response, max_len: usize) -> Result<Vec<u8>> {
    let mut buf = Vec::with_capacity(max_len.min(64 * 1024));
    while buf.len() < max_len {
        match tokio::time::timeout(Duration::from_secs(12), resp.chunk()).await {
            Ok(Ok(Some(chunk))) => {
                let remaining = max_len - buf.len();
                if chunk.len() > remaining {
                    buf.extend_from_slice(&chunk[..remaining]);
                    break;
                }
                buf.extend_from_slice(&chunk);
            }
            Ok(Ok(None)) => break,
            Ok(Err(e)) => return Err(e.into()),
            Err(_) => bail!("{}", t!("err-audio-range-read-timeout")),
        }
    }
    Ok(buf)
}

struct StreamInner {
    buf: Vec<u8>,
    total_len: Option<u64>,
    finished: bool,
    cancelled: bool,
    error: Option<String>,
}

/// Producer handle feeding HTTP chunks into an in-memory fallback [`ProgressiveStream`].
#[derive(Clone)]
pub struct ProgressiveWriter {
    shared: Arc<(Mutex<StreamInner>, Condvar)>,
    cancel_notify: Arc<Notify>,
}

impl ProgressiveWriter {
    pub fn push(&self, chunk: &[u8]) -> bool {
        let (lock, cv) = &*self.shared;
        let Ok(mut st) = lock.lock() else {
            return false;
        };
        if st.cancelled || st.buf.len().saturating_add(chunk.len()) > MAX_MEMORY_STREAM_BYTES {
            if !st.cancelled {
                st.error = Some(t!("err-audio-stream-too-large").to_string());
                st.finished = true;
                cv.notify_all();
            }
            return false;
        }
        st.buf.extend_from_slice(chunk);
        cv.notify_all();
        true
    }

    pub fn is_cancelled(&self) -> bool {
        self.shared.0.lock().map(|st| st.cancelled).unwrap_or(true)
    }

    pub fn cancel_notify(&self) -> &Arc<Notify> {
        &self.cancel_notify
    }

    pub fn finish(&self) {
        let (lock, cv) = &*self.shared;
        if let Ok(mut st) = lock.lock() {
            st.finished = true;
            if st.total_len.is_none() {
                st.total_len = Some(st.buf.len() as u64);
            }
            cv.notify_all();
        }
    }

    pub fn fail(&self, msg: String) {
        let (lock, cv) = &*self.shared;
        if let Ok(mut st) = lock.lock() {
            st.error = Some(msg);
            st.finished = true;
            cv.notify_all();
        }
    }
}

enum StreamBacking {
    /// True HTTP Range sliding-window stream (<= 2 MB RAM, 0 disk writes, instant seek).
    Range(RangeStream),
    /// Fast single-GET progressive in-memory stream (<= 20 MB tracks, 48 KB bootstrap).
    Memory {
        shared: Arc<(Mutex<StreamInner>, Condvar)>,
        cancel_notify: Arc<Notify>,
    },
}

/// Seekable [`MediaSource`] backed by single-GET progressive streaming (<= 20 MB)
/// or a 2 MB HTTP Range sliding window (> 20 MB), with zero disk audio cache.
pub struct ProgressiveStream {
    backing: StreamBacking,
    pos: u64,
    ext_hint: String,
    stream_error: Arc<Mutex<Option<String>>>,
}

impl ProgressiveStream {
    pub fn pair(total_len: Option<u64>, ext_hint: &str) -> (ProgressiveWriter, Self) {
        let initial_cap = total_len
            .map(|n| {
                usize::try_from(n)
                    .unwrap_or(usize::MAX)
                    .min(MAX_PREALLOC_BYTES)
            })
            .unwrap_or(128 * 1024);
        let shared = Arc::new((
            Mutex::new(StreamInner {
                buf: Vec::with_capacity(initial_cap),
                total_len,
                finished: false,
                cancelled: false,
                error: None,
            }),
            Condvar::new(),
        ));
        let cancel_notify = Arc::new(Notify::new());
        (
            ProgressiveWriter {
                shared: Arc::clone(&shared),
                cancel_notify: Arc::clone(&cancel_notify),
            },
            Self {
                backing: StreamBacking::Memory {
                    shared,
                    cancel_notify,
                },
                pos: 0,
                ext_hint: ext_hint.to_string(),
                stream_error: Arc::new(Mutex::new(None)),
            },
        )
    }

    fn from_range(range: RangeStream, ext_hint: &str) -> Self {
        Self {
            backing: StreamBacking::Range(range),
            pos: 0,
            ext_hint: ext_hint.to_string(),
            stream_error: Arc::new(Mutex::new(None)),
        }
    }

    pub fn ext_hint(&self) -> &str {
        &self.ext_hint
    }

    pub fn stream_error_handle(&self) -> Arc<Mutex<Option<String>>> {
        Arc::clone(&self.stream_error)
    }
}

fn cancel_condvar<T>(shared: &(Mutex<T>, Condvar), mark: impl FnOnce(&mut T)) {
    if let Ok(mut st) = shared.0.lock() {
        mark(&mut st);
        shared.1.notify_all();
    }
}

impl Drop for ProgressiveStream {
    fn drop(&mut self) {
        match &self.backing {
            // `RangeStream::drop` performs cancellation and aborts in-flight fetch tasks.
            StreamBacking::Range(_) => {}
            StreamBacking::Memory {
                shared,
                cancel_notify,
            } => {
                cancel_condvar(shared, |st| {
                    st.cancelled = true;
                    st.buf = Vec::new();
                });
                cancel_notify.notify_waiters();
                cancel_notify.notify_one();
            }
        }
    }
}

impl Read for ProgressiveStream {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        match &self.backing {
            StreamBacking::Range(rs) => match rs.read_at(self.pos, out) {
                Ok(n) => {
                    self.pos += n as u64;
                    Ok(n)
                }
                Err(e) => {
                    record_stream_error(&self.stream_error, e.to_string());
                    Err(e)
                }
            },
            StreamBacking::Memory { shared, .. } => {
                let (lock, cv) = &**shared;
                let mut st = lock
                    .lock()
                    .map_err(|_| io::Error::other("stream lock poisoned"))?;

                loop {
                    if st.cancelled {
                        return Ok(0);
                    }
                    let pos = self.pos as usize;
                    if pos < st.buf.len() {
                        let avail = st.buf.len() - pos;
                        let n = avail.min(out.len());
                        out[..n].copy_from_slice(&st.buf[pos..pos + n]);
                        self.pos += n as u64;
                        return Ok(n);
                    }
                    if st.finished {
                        if let Some(ref err) = st.error {
                            record_stream_error(&self.stream_error, err.clone());
                            return Err(io::Error::other(err.clone()));
                        }
                        return Ok(0);
                    }
                    let (guard, wait_res) = cv
                        .wait_timeout(st, Duration::from_secs(15))
                        .map_err(|_| io::Error::other("stream condvar poisoned"))?;
                    st = guard;
                    if st.cancelled {
                        return Ok(0);
                    }
                    if wait_res.timed_out() && (self.pos as usize) >= st.buf.len() && !st.finished {
                        let msg = t!("err-audio-read-timeout").to_string();
                        record_stream_error(&self.stream_error, &msg);
                        return Err(io::Error::new(io::ErrorKind::TimedOut, msg));
                    }
                }
            }
        }
    }
}

impl Seek for ProgressiveStream {
    fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
        let new_pos: i128 = match &self.backing {
            StreamBacking::Range(rs) => match from {
                SeekFrom::Start(n) => i128::from(n),
                SeekFrom::Current(delta) => i128::from(self.pos) + i128::from(delta),
                SeekFrom::End(delta) => i128::from(rs.total_len) + i128::from(delta),
            },
            StreamBacking::Memory { shared, .. } => {
                let (lock, _cv) = &**shared;
                let st = lock
                    .lock()
                    .map_err(|_| io::Error::other("stream lock poisoned"))?;

                match from {
                    SeekFrom::Start(n) => i128::from(n),
                    SeekFrom::Current(delta) => i128::from(self.pos) + i128::from(delta),
                    SeekFrom::End(delta) => {
                        let len = if let Some(total) = st.total_len {
                            total
                        } else if st.finished {
                            if let Some(ref err) = st.error {
                                return Err(io::Error::other(err.clone()));
                            }
                            if st.cancelled {
                                return Err(io::Error::new(
                                    io::ErrorKind::Interrupted,
                                    t!("err-audio-stream-cancelled").to_string(),
                                ));
                            }
                            st.buf.len() as u64
                        } else {
                            return Err(io::Error::new(
                                io::ErrorKind::Unsupported,
                                "cannot seek from end with unknown stream length",
                            ));
                        };
                        i128::from(len) + i128::from(delta)
                    }
                }
            }
        };

        if new_pos < 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "cannot seek before start of stream",
            ));
        }
        self.pos = new_pos as u64;
        Ok(self.pos)
    }
}

impl MediaSource for ProgressiveStream {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        match &self.backing {
            StreamBacking::Range(rs) => Some(rs.total_len),
            StreamBacking::Memory { shared, .. } => {
                let st = shared.0.lock().ok()?;
                st.total_len
                    .or_else(|| st.finished.then_some(st.buf.len() as u64))
            }
        }
    }
}

/// Custom pure-Rust Symphonia -> Rodio `Source` that natively handles Bilibili fragmented
/// DASH `.m4s` (ISO-BMFF `moof`/`mdat`), AAC, MP3, and FLAC over a live
/// [`ProgressiveStream`] with sample-accurate seek support and packet-batched 10-band EQ.
pub struct SymphoniaSource {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    track_id: u32,
    time_base: Option<TimeBase>,
    channels: u16,
    sample_rate: u32,
    total_duration: Option<Duration>,
    samples: Vec<f32>,
    buf_pos: usize,
    shared_eq: Arc<Mutex<EqConfig>>,
    eq_version: Arc<AtomicU64>,
    seen_eq_version: u64,
    eq_rate_dirty: bool,
    eq_proc: EqProcessor,
    stream_error: Arc<Mutex<Option<String>>>,
}

impl SymphoniaSource {
    pub fn open_stream(
        stream: ProgressiveStream,
        shared_eq: Arc<Mutex<EqConfig>>,
        eq_version: Arc<AtomicU64>,
    ) -> Result<Self> {
        let ext = stream.ext_hint().to_string();
        let stream_error = stream.stream_error_handle();
        Self::open_media_source(
            Box::new(stream),
            Some(ext.as_str()),
            shared_eq,
            eq_version,
            stream_error,
        )
    }

    pub fn stream_error_handle(&self) -> Arc<Mutex<Option<String>>> {
        Arc::clone(&self.stream_error)
    }

    /// Opens a decoder over a local audio file (e.g. a downloaded track), hinting the probe with
    /// the file extension. Decode errors are reported through the returned handle like streams.
    pub fn open_local_file(
        path: &Path,
        shared_eq: Arc<Mutex<EqConfig>>,
        eq_version: Arc<AtomicU64>,
    ) -> Result<Self> {
        let file = File::open(path).with_context(|| {
            t!("err-audio-open-file", path = path.display().to_string()).to_string()
        })?;
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let stream_error = Arc::new(Mutex::new(None));
        Self::open_media_source(
            Box::new(file),
            Some(ext.as_str()),
            shared_eq,
            eq_version,
            stream_error,
        )
    }

    fn open_media_source(
        source: Box<dyn MediaSource>,
        ext_hint: Option<&str>,
        shared_eq: Arc<Mutex<EqConfig>>,
        eq_version: Arc<AtomicU64>,
        stream_error: Arc<Mutex<Option<String>>>,
    ) -> Result<Self> {
        let mss = MediaSourceStream::new(source, Default::default());

        let mut hint = Hint::new();
        if let Some(ext) = ext_hint
            && !ext.is_empty()
        {
            hint.with_extension(ext);
        }

        let format = symphonia::default::get_probe()
            .probe(
                &hint,
                mss,
                FormatOptions::default(),
                MetadataOptions::default(),
            )
            .map_err(|e| {
                let err = e.to_string();
                anyhow::anyhow!("{}", t!("err-audio-probe", err = err.as_str()))
            })?;

        let track = format
            .default_track(TrackType::Audio)
            .with_context(|| t!("err-audio-no-track").to_string())?;

        let track_id = track.id;
        let time_base = track.time_base;
        let Some(CodecParameters::Audio(audio_params)) = track.codec_params.as_ref() else {
            bail!("{}", t!("err-audio-no-track"));
        };
        let audio_params = audio_params.clone();
        let sample_rate = audio_params.sample_rate.unwrap_or(44_100).max(1);
        let channels = audio_params
            .channels
            .as_ref()
            .map(|c| c.count() as u16)
            .unwrap_or(2)
            .max(1);
        let total_duration = track
            .duration
            .and_then(|dur| time_base.and_then(|tb| tb.calc_duration(dur)))
            .map(|t| duration_from_secs_clamped(t.as_secs_f64()))
            .or_else(|| {
                track
                    .num_frames
                    .map(|frames| duration_from_secs_clamped(frames as f64 / sample_rate as f64))
            });

        let decoder = symphonia::default::get_codecs()
            .make_audio_decoder(&audio_params, &AudioDecoderOptions::default())
            .map_err(|e| {
                let err = e.to_string();
                anyhow::anyhow!("{}", t!("err-audio-decoder", err = err.as_str()))
            })?;

        let seen_eq_version = eq_version.load(Ordering::Relaxed);
        let initial_eq = shared_eq.lock().map(|g| g.clone()).unwrap_or_default();
        let eq_proc = EqProcessor::new(sample_rate, initial_eq);

        let mut src = Self {
            format,
            decoder,
            track_id,
            time_base,
            channels,
            sample_rate,
            total_duration,
            samples: Vec::new(),
            buf_pos: 0,
            shared_eq,
            eq_version,
            seen_eq_version,
            eq_rate_dirty: false,
            eq_proc,
            stream_error,
        };

        // Decode the first packet immediately so channel count and sample rate are verified
        // from actual audio frames.
        if !src.decode_next_packet() {
            if let Some(msg) = src.stream_error.lock().ok().and_then(|mut g| g.take()) {
                bail!("{msg}");
            }
            bail!("{}", t!("err-audio-no-track"));
        }
        Ok(src)
    }

    fn sync_eq_if_changed(&mut self) {
        let ver = self.eq_version.load(Ordering::Relaxed);
        if (ver != self.seen_eq_version || self.eq_rate_dirty)
            && let Ok(cfg) = self.shared_eq.try_lock()
        {
            self.seen_eq_version = ver;
            self.eq_rate_dirty = false;
            self.eq_proc.update_config(self.sample_rate, cfg.clone());
        }
    }

    fn decode_next_packet_with_pts(
        &mut self,
        apply_eq: bool,
    ) -> Option<symphonia::core::units::Timestamp> {
        const MAX_CONSECUTIVE_DECODE_ERRORS: usize = 32;
        self.samples.clear();
        self.buf_pos = 0;
        let mut consecutive_errors = 0usize;

        loop {
            let packet = match self.format.next_packet() {
                Ok(Some(p)) => p,
                Ok(None) => return None,
                Err(SymphError::IoError(err))
                    if err.kind() == std::io::ErrorKind::UnexpectedEof =>
                {
                    return None;
                }
                Err(SymphError::IoError(err)) => {
                    record_stream_error(&self.stream_error, err.to_string());
                    return None;
                }
                Err(SymphError::ResetRequired) => {
                    consecutive_errors += 1;
                    if consecutive_errors > MAX_CONSECUTIVE_DECODE_ERRORS {
                        record_stream_error(
                            &self.stream_error,
                            t!("err-audio-demux-reset-loop").to_string(),
                        );
                        return None;
                    }
                    self.decoder.reset();
                    continue;
                }
                Err(err) => {
                    record_stream_error(&self.stream_error, err.to_string());
                    return None;
                }
            };

            if packet.track_id != self.track_id {
                continue;
            }
            let pts = packet.pts;

            match self.decoder.decode(&packet) {
                Ok(decoded) => {
                    consecutive_errors = 0;
                    let spec = decoded.spec();
                    let prev_rate = self.sample_rate;
                    self.sample_rate = spec.rate().max(1);
                    self.channels = spec.channels().count().max(1) as u16;
                    if self.sample_rate != prev_rate {
                        if let Ok(cfg) = self.shared_eq.try_lock() {
                            self.eq_proc.update_config(self.sample_rate, cfg.clone());
                        } else {
                            // Never block the audio thread on the UI-held EQ config lock; retry
                            // on the next packet.
                            self.eq_rate_dirty = true;
                        }
                    }
                    if decoded.is_empty() {
                        continue;
                    }
                    decoded.copy_to_vec_interleaved(&mut self.samples);
                    if self.samples.is_empty() {
                        continue;
                    }
                    if apply_eq {
                        self.sync_eq_if_changed();
                        self.eq_proc
                            .process_interleaved(&mut self.samples, self.channels as usize);
                    }
                    return Some(pts);
                }
                Err(SymphError::DecodeError(msg)) => {
                    consecutive_errors += 1;
                    if consecutive_errors > MAX_CONSECUTIVE_DECODE_ERRORS {
                        record_stream_error(&self.stream_error, msg.to_string());
                        return None;
                    }
                }
                Err(SymphError::ResetRequired) => {
                    consecutive_errors += 1;
                    if consecutive_errors > MAX_CONSECUTIVE_DECODE_ERRORS {
                        record_stream_error(
                            &self.stream_error,
                            t!("err-audio-decoder-reset-loop").to_string(),
                        );
                        return None;
                    }
                    self.decoder.reset();
                }
                Err(err) => {
                    record_stream_error(&self.stream_error, err.to_string());
                    return None;
                }
            }
        }
    }

    fn decode_next_packet(&mut self) -> bool {
        self.decode_next_packet_with_pts(true).is_some()
    }
}

impl Iterator for SymphoniaSource {
    type Item = f32;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        if self.buf_pos >= self.samples.len() && !self.decode_next_packet() {
            return None;
        }
        let sample = self.samples[self.buf_pos];
        self.buf_pos += 1;
        Some(sample)
    }
}

impl Source for SymphoniaSource {
    fn current_span_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> rodio::ChannelCount {
        NonZeroU16::new(self.channels).unwrap_or(rodio::nz!(2))
    }

    fn sample_rate(&self) -> rodio::SampleRate {
        NonZeroU32::new(self.sample_rate).unwrap_or(rodio::nz!(44_100))
    }

    fn total_duration(&self) -> Option<Duration> {
        self.total_duration
    }

    fn try_seek(&mut self, pos: Duration) -> std::result::Result<(), rodio::source::SeekError> {
        let target = Time::try_new(
            i64::try_from(pos.as_secs()).unwrap_or(i64::MAX),
            pos.subsec_nanos(),
        )
        .ok_or(rodio::source::SeekError::NotSupported {
            underlying_source: "symphonia",
        })?;
        let seeked = match self.format.seek(
            SeekMode::Accurate,
            SeekTo::Time {
                time: target,
                track_id: Some(self.track_id),
            },
        ) {
            Ok(seeked) => seeked,
            Err(_) => {
                // A failed accurate seek can leave the decoder/cursor in an undefined state and
                // stale samples pending; clear them so playback does not resume desynchronized.
                self.decoder.reset();
                self.eq_proc.reset();
                self.samples.clear();
                self.buf_pos = 0;
                return Err(rodio::source::SeekError::NotSupported {
                    underlying_source: "symphonia",
                });
            }
        };
        self.decoder.reset();
        self.eq_proc.reset();
        self.samples.clear();
        self.buf_pos = 0;
        // A failed read inside `format.seek` is recorded in the shared error slot; once the
        // accurate seek succeeded it must not be misreported as a fatal error at track end.
        if let Ok(mut guard) = self.stream_error.lock() {
            *guard = None;
        }

        // Trim pre-roll samples between fragment/packet start (`actual_ts`) and `required_ts`
        // so audio playback stays aligned with rodio's reported `get_pos()` and LRC lyrics.
        if seeked.required_ts > seeked.actual_ts
            && let Some(tb) = self.time_base
            && let Some(req_time) = tb.calc_time(seeked.required_ts)
        {
            let req_secs = req_time.as_secs_f64();
            loop {
                let Some(pts) = self.decode_next_packet_with_pts(false) else {
                    let has_stream_error = self
                        .stream_error
                        .lock()
                        .map(|g| g.is_some())
                        .unwrap_or(false);
                    self.samples.clear();
                    self.buf_pos = 0;
                    if has_stream_error {
                        return Err(rodio::source::SeekError::NotSupported {
                            underlying_source: "symphonia",
                        });
                    }
                    // Reached EOF before the requested position; playback ends cleanly.
                    break;
                };
                let Some(pkt_time) = tb.calc_time(pts) else {
                    self.samples.clear();
                    self.buf_pos = 0;
                    return Err(rodio::source::SeekError::NotSupported {
                        underlying_source: "symphonia",
                    });
                };
                let pkt_secs = pkt_time.as_secs_f64();
                let ch = self.channels.max(1) as usize;
                let pkt_frames = self.samples.len() / ch;
                let pkt_dur = pkt_frames as f64 / self.sample_rate.max(1) as f64;
                if pkt_secs + pkt_dur <= req_secs {
                    continue;
                }
                let skip_frames =
                    ((req_secs - pkt_secs).max(0.0) * self.sample_rate as f64).round() as usize;
                self.sync_eq_if_changed();
                self.eq_proc.process_interleaved(&mut self.samples, ch);
                self.buf_pos = (skip_frames * ch).min(self.samples.len());
                break;
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Default)]
pub struct AudioSnapshot {
    pub track_key: Option<Arc<str>>,
    pub load_seq: u64,
    pub is_playing: bool,
    pub is_loaded: bool,
    pub position_secs: f64,
    pub duration_secs: f64,
    pub volume: f32,
    pub finished_seq: u64,
    pub last_error: Option<Arc<str>>,
    pub error_seq: u64,
}

enum AudioCmd {
    Load {
        cmd_seq: u64,
        track_key: Arc<str>,
        load_seq: u64,
        decoder: Box<SymphoniaSource>,
        duration_hint_secs: u64,
    },
    Stop {
        cmd_seq: u64,
    },
    TogglePlayPause,
    Seek(Duration),
    SetVolume(f32),
    /// No-op used by the OS device-error callback to interrupt an idle blocking `recv()`.
    Wake,
    Shutdown,
}

#[derive(Clone)]
pub struct AudioEngine {
    tx: mpsc::Sender<AudioCmd>,
    snapshot: Arc<Mutex<AudioSnapshot>>,
    shared_eq: Arc<Mutex<EqConfig>>,
    eq_version: Arc<AtomicU64>,
    next_load_seq: Arc<AtomicU64>,
    latest_cmd_seq: Arc<AtomicU64>,
    wake: WakeSlot,
}

impl AudioEngine {
    pub fn new(initial_volume: f32, initial_eq: EqConfig) -> Self {
        let (tx, rx) = mpsc::channel::<AudioCmd>();
        let vol = initial_volume.clamp(0.0, 1.0);
        let snapshot = Arc::new(Mutex::new(AudioSnapshot {
            volume: vol,
            ..Default::default()
        }));
        let shared_eq = Arc::new(Mutex::new(initial_eq));
        let eq_version = Arc::new(AtomicU64::new(0));
        let next_load_seq = Arc::new(AtomicU64::new(1));
        let latest_cmd_seq = Arc::new(AtomicU64::new(0));
        let wake = new_wake_slot();
        let snap_bg = Arc::clone(&snapshot);
        let wake_bg = Arc::clone(&wake);
        let cmd_seq_bg = Arc::clone(&latest_cmd_seq);
        // Cloned into the audio thread so the cpal error callback can interrupt an idle blocking
        // receive instead of relying on a periodic poll.
        let wake_tx = tx.clone();

        let engine = Self {
            tx,
            snapshot,
            shared_eq,
            eq_version,
            next_load_seq,
            latest_cmd_seq,
            wake,
        };

        if let Err(err) = thread::Builder::new()
            .name("blm-audio".to_string())
            .spawn(move || audio_thread_loop(rx, snap_bg, wake_bg, cmd_seq_bg, vol, wake_tx))
        {
            crate::logging::error(format!("failed to spawn audio thread: {err}"));

            engine.report_error(t!("err-audio-thread-stopped").to_string());
        }
        engine
    }

    fn report_error(&self, msg: String) {
        let changed = if let Ok(mut snap) = self.snapshot.lock() {
            let changed = snap.last_error.as_deref() != Some(msg.as_str());
            if changed {
                snap.last_error = Some(Arc::from(msg));
                snap.error_seq = snap.error_seq.wrapping_add(1);
            }
            changed
        } else {
            false
        };
        if changed {
            notify_wake(&self.wake);
        }
    }

    pub fn set_wake_callback(&self, cb: WakeCallback) {
        set_wake_callback(&self.wake, cb);
    }

    pub fn set_eq(&self, eq: EqConfig) {
        if let Ok(mut guard) = self.shared_eq.lock() {
            *guard = eq;
            self.eq_version.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn snapshot(&self) -> AudioSnapshot {
        self.snapshot.lock().map(|g| g.clone()).unwrap_or_default()
    }

    pub fn open_decoder(&self, stream: ProgressiveStream) -> Result<SymphoniaSource> {
        SymphoniaSource::open_stream(
            stream,
            Arc::clone(&self.shared_eq),
            Arc::clone(&self.eq_version),
        )
    }

    pub fn open_local_decoder(&self, path: &Path) -> Result<SymphoniaSource> {
        SymphoniaSource::open_local_file(
            path,
            Arc::clone(&self.shared_eq),
            Arc::clone(&self.eq_version),
        )
    }

    pub fn load(
        &self,
        track_key: String,
        decoder: SymphoniaSource,
        duration_hint_secs: u64,
    ) -> (u64, u64) {
        let load_seq = self.next_load_seq.fetch_add(1, Ordering::Relaxed);
        let cmd_seq = self.latest_cmd_seq.fetch_add(1, Ordering::AcqRel) + 1;
        let key: Arc<str> = Arc::from(track_key);
        let finished_seq = if let Ok(mut snap) = self.snapshot.lock() {
            snap.track_key = Some(Arc::clone(&key));
            snap.load_seq = load_seq;
            snap.is_playing = true;
            snap.is_loaded = true;
            snap.position_secs = 0.0;
            snap.last_error = None;
            snap.finished_seq
        } else {
            0
        };
        if self
            .tx
            .send(AudioCmd::Load {
                cmd_seq,
                track_key: key,
                load_seq,
                decoder: Box::new(decoder),
                duration_hint_secs,
            })
            .is_err()
        {
            if let Ok(mut snap) = self.snapshot.lock() {
                snap.track_key = None;
                snap.is_playing = false;
                snap.is_loaded = false;
            }
            self.report_error(t!("err-audio-thread-stopped").to_string());
        }
        (load_seq, finished_seq)
    }

    pub fn stop(&self) {
        let cmd_seq = self.latest_cmd_seq.fetch_add(1, Ordering::AcqRel) + 1;
        if let Ok(mut snap) = self.snapshot.lock() {
            snap.track_key = None;
            snap.is_playing = false;
            snap.is_loaded = false;
            snap.position_secs = 0.0;
            snap.duration_secs = 0.0;
            snap.last_error = None;
        }
        if self.tx.send(AudioCmd::Stop { cmd_seq }).is_err() {
            self.report_error(t!("err-audio-thread-stopped").to_string());
        }
    }

    pub fn toggle_play_pause(&self) {
        if self.tx.send(AudioCmd::TogglePlayPause).is_err() {
            self.report_error(t!("err-audio-thread-stopped").to_string());
        }
    }

    pub fn seek(&self, secs: f64) {
        if !secs.is_finite() {
            return;
        }
        if self
            .tx
            .send(AudioCmd::Seek(duration_from_secs_clamped(secs)))
            .is_err()
        {
            self.report_error(t!("err-audio-thread-stopped").to_string());
        }
    }

    pub fn set_volume(&self, volume: f32) {
        if self
            .tx
            .send(AudioCmd::SetVolume(volume.clamp(0.0, 1.0)))
            .is_err()
        {
            self.report_error(t!("err-audio-thread-stopped").to_string());
        }
    }

    pub fn shutdown(&self) {
        let _ = self.tx.send(AudioCmd::Shutdown);
    }
}

fn open_default_mixer_sink(
    device_err: &Arc<AtomicBool>,
    wake_tx: &mpsc::Sender<AudioCmd>,
) -> std::result::Result<MixerDeviceSink, rodio::DeviceSinkError> {
    let err_flag = Arc::clone(device_err);
    let wake_tx = wake_tx.clone();
    let mut mixer_sink = match DeviceSinkBuilder::from_default_device() {
        Ok(builder) => builder
            .with_error_callback(move |_err| {
                err_flag.store(true, Ordering::Release);
                // Unblock the audio thread if it is sitting idle in `recv()`.
                let _ = wake_tx.send(AudioCmd::Wake);
            })
            .open_sink_or_fallback()?,
        Err(_) => DeviceSinkBuilder::open_default_sink()?,
    };
    mixer_sink.log_on_drop(false);
    device_err.store(false, Ordering::Release);
    Ok(mixer_sink)
}

fn audio_thread_loop(
    rx: mpsc::Receiver<AudioCmd>,
    snapshot: Arc<Mutex<AudioSnapshot>>,
    wake: WakeSlot,
    latest_cmd_seq: Arc<AtomicU64>,
    mut volume: f32,
    wake_tx: mpsc::Sender<AudioCmd>,
) {
    let device_err = Arc::new(AtomicBool::new(false));
    let mut output = match open_default_mixer_sink(&device_err, &wake_tx) {
        Ok(mixer_sink) => Some(mixer_sink),
        Err(err) => {
            if let Ok(mut snap) = snapshot.lock() {
                let msg = err.to_string();
                snap.last_error = Some(Arc::from(
                    t!("err-audio-device-init", err = msg.as_str()).to_string(),
                ));
                snap.error_seq = snap.error_seq.wrapping_add(1);
            }
            notify_wake(&wake);
            None
        }
    };

    let mut sink: Option<Player> = None;
    let mut stream_err_handle: Option<Arc<Mutex<Option<String>>>> = None;
    let mut duration_secs: f64 = 0.0;
    let mut finished_seq: u64 = 0;
    let mut active_playback = false;
    let mut applied_cmd_seq: u64 = 0;

    loop {
        // Keep polling while playback is active even when the sink is momentarily empty; otherwise
        // a final frame consumed between the snapshot update and this check could leave the thread
        // blocked in `recv()` and never report completion.
        let is_actively_playing = active_playback && sink.as_ref().is_some_and(|s| !s.is_paused());

        // Poll only while audio is actually advancing (progress/auto-advance). Otherwise block
        // until a command arrives; the device-error callback sends `AudioCmd::Wake`, so an idle
        // thread costs zero wakeups instead of a 1s poll.
        let wait_timeout = is_actively_playing.then_some(PLAYBACK_PROGRESS_INTERVAL);

        let first_cmd = match wait_timeout {
            Some(timeout) => match rx.recv_timeout(timeout) {
                Ok(cmd) => Some(cmd),
                Err(mpsc::RecvTimeoutError::Timeout) => None,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            },
            None => match rx.recv() {
                Ok(cmd) => Some(cmd),
                Err(_) => break,
            },
        };

        let mut should_wake = false;

        if let Some(cmd0) = first_cmd {
            // Drain and coalesce queued commands so rapid seeks/volume drags/track skips
            // never stall the audio thread executing superseded intermediate work.
            struct PendingLoad {
                cmd_seq: u64,
                track_key: Arc<str>,
                load_seq: u64,
                decoder: Box<SymphoniaSource>,
                duration_hint_secs: u64,
            }
            let mut pending_load: Option<PendingLoad> = None;
            let mut pending_stop: Option<u64> = None;
            let mut toggle_count: usize = 0;
            let mut pending_seek: Option<Duration> = None;
            let mut pending_vol: Option<f32> = None;

            let mut ingest = |cmd: AudioCmd| -> bool {
                match cmd {
                    AudioCmd::Load {
                        cmd_seq,
                        track_key,
                        load_seq,
                        decoder,
                        duration_hint_secs,
                    } => {
                        pending_load = Some(PendingLoad {
                            cmd_seq,
                            track_key,
                            load_seq,
                            decoder,
                            duration_hint_secs,
                        });
                        pending_stop = None;
                        toggle_count = 0;
                        pending_seek = None;
                    }
                    AudioCmd::Stop { cmd_seq } => {
                        pending_load = None;
                        pending_stop = Some(cmd_seq);
                        toggle_count = 0;
                        pending_seek = None;
                    }
                    AudioCmd::TogglePlayPause => toggle_count += 1,
                    AudioCmd::Seek(pos) => pending_seek = Some(pos),
                    AudioCmd::SetVolume(v) => pending_vol = Some(v),
                    AudioCmd::Wake => {}
                    AudioCmd::Shutdown => return true,
                }
                false
            };

            let mut shutdown = ingest(cmd0);
            while !shutdown {
                match rx.try_recv() {
                    Ok(next_cmd) => shutdown = ingest(next_cmd),
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        shutdown = true;
                        break;
                    }
                }
            }

            if shutdown {
                if let Some(old) = sink.take() {
                    old.stop();
                }
                break;
            }

            if let Some(v) = pending_vol {
                volume = v.clamp(0.0, 1.0);
                if let Some(ref s) = sink {
                    s.set_volume(volume);
                }
            }

            if let Some(cmd_seq) = pending_stop {
                applied_cmd_seq = cmd_seq;
                if let Some(old) = sink.take() {
                    old.stop();
                }
                stream_err_handle = None;
                active_playback = false;
                duration_secs = 0.0;
                if let Ok(mut snap) = snapshot.lock()
                    && applied_cmd_seq == latest_cmd_seq.load(Ordering::Acquire)
                {
                    snap.track_key = None;
                    snap.is_playing = false;
                    snap.is_loaded = false;
                    snap.position_secs = 0.0;
                    snap.duration_secs = 0.0;
                    snap.last_error = None;
                }
                should_wake = true;
            } else if let Some(PendingLoad {
                cmd_seq,
                track_key: key,
                load_seq,
                decoder,
                duration_hint_secs,
            }) = pending_load
            {
                applied_cmd_seq = cmd_seq;
                // Dropping old player also drops its ProgressiveStream, cancelling its HTTP task
                if let Some(old) = sink.take() {
                    old.stop();
                }
                stream_err_handle = None;
                active_playback = false;

                if device_err.swap(false, Ordering::AcqRel) {
                    output = None;
                }
                if output.is_none() {
                    match open_default_mixer_sink(&device_err, &wake_tx) {
                        Ok(mixer_sink) => output = Some(mixer_sink),
                        Err(err) => {
                            if let Ok(mut snap) = snapshot.lock()
                                && applied_cmd_seq == latest_cmd_seq.load(Ordering::Acquire)
                            {
                                let msg = err.to_string();
                                snap.track_key = None;
                                snap.load_seq = load_seq;
                                snap.last_error = Some(Arc::from(
                                    t!("err-audio-device-init", err = msg.as_str()).to_string(),
                                ));
                                snap.error_seq = snap.error_seq.wrapping_add(1);
                                snap.is_playing = false;
                                snap.is_loaded = false;
                            }
                            notify_wake(&wake);
                            continue;
                        }
                    }
                }
                let Some(mixer_sink) = output.as_ref() else {
                    continue;
                };

                let detected = decoder
                    .total_duration()
                    .map(|d| d.as_secs_f64())
                    .unwrap_or(0.0);
                duration_secs = if detected > 0.5 {
                    detected
                } else {
                    duration_hint_secs as f64
                };
                let err_handle = decoder.stream_error_handle();

                let (new_sink, queue_out) = Player::new();
                new_sink.set_volume(volume);
                new_sink.append(*decoder);
                new_sink.play();
                // Add to the mixer only after appending, so the queue's metadata reports the
                // decoder's real channel count / sample rate instead of the empty-queue defaults.
                mixer_sink.mixer().add(queue_out);
                sink = Some(new_sink);
                stream_err_handle = Some(err_handle);
                active_playback = true;
                if let Ok(mut snap) = snapshot.lock()
                    && applied_cmd_seq == latest_cmd_seq.load(Ordering::Acquire)
                {
                    snap.track_key = Some(key);
                    snap.load_seq = load_seq;
                    snap.is_playing = true;
                    snap.is_loaded = true;
                    snap.position_secs = 0.0;
                    snap.duration_secs = duration_secs;
                    snap.volume = volume;
                    snap.last_error = None;
                }
                should_wake = true;
            }

            if toggle_count % 2 == 1
                && let Some(ref s) = sink
            {
                if s.is_paused() {
                    s.play();
                } else {
                    s.pause();
                }
                should_wake = true;
            }

            if let Some(pos) = pending_seek
                && let Some(ref s) = sink
            {
                let target = if duration_secs > 0.5 {
                    pos.min(duration_from_secs_clamped((duration_secs - 0.25).max(0.0)))
                } else {
                    pos
                };
                if s.try_seek(target).is_err() && target > Duration::from_secs(1) {
                    let _ = s.try_seek(target.saturating_sub(Duration::from_secs(1)));
                }
                should_wake = true;
            }
        }

        // Recover cleanly if the OS audio device disconnected/switched mid-playback.
        if device_err.swap(false, Ordering::AcqRel) {
            if let Some(old) = sink.take() {
                old.stop();
            }
            output = open_default_mixer_sink(&device_err, &wake_tx).ok();
            stream_err_handle = None;
            active_playback = false;
            duration_secs = 0.0;
            if let Ok(mut snap) = snapshot.lock()
                && applied_cmd_seq == latest_cmd_seq.load(Ordering::Acquire)
            {
                snap.track_key = None;
                snap.is_playing = false;
                snap.is_loaded = false;
                snap.position_secs = 0.0;
                snap.duration_secs = 0.0;
                snap.last_error = Some(Arc::from(t!("err-audio-output-disconnected").to_string()));
                snap.error_seq = snap.error_seq.wrapping_add(1);
            }
            should_wake = true;
        }

        let mut clear_finished_sink = false;
        if let Some(ref s) = sink {
            if active_playback && s.empty() {
                active_playback = false;
                clear_finished_sink = true;
                let stream_err = stream_err_handle
                    .take()
                    .and_then(|h| h.lock().ok().and_then(|mut g| g.take()));
                if let Ok(mut snap) = snapshot.lock()
                    && applied_cmd_seq == latest_cmd_seq.load(Ordering::Acquire)
                {
                    if let Some(err_msg) = stream_err {
                        snap.track_key = None;
                        snap.is_playing = false;
                        snap.is_loaded = false;
                        snap.last_error = Some(Arc::from(err_msg));
                        snap.error_seq = snap.error_seq.wrapping_add(1);
                    } else {
                        finished_seq = finished_seq.wrapping_add(1);
                        snap.is_playing = false;
                        snap.is_loaded = false;
                        snap.position_secs = duration_secs;
                        snap.finished_seq = finished_seq;
                    }
                }
                should_wake = true;
            } else if let Ok(mut snap) = snapshot.lock()
                && applied_cmd_seq == latest_cmd_seq.load(Ordering::Acquire)
            {
                let pos = s.get_pos().as_secs_f64();
                let clamped_pos = if duration_secs > 0.0 {
                    pos.min(duration_secs)
                } else {
                    pos
                };
                snap.is_loaded = true;
                snap.is_playing = !s.is_paused() && !s.empty();
                snap.position_secs = clamped_pos;
                snap.duration_secs = duration_secs;
                snap.volume = volume;
                snap.finished_seq = finished_seq;
            }
        } else if let Ok(mut snap) = snapshot.lock()
            && applied_cmd_seq == latest_cmd_seq.load(Ordering::Acquire)
        {
            let preserve_finished = finished_seq > 0
                && snap.finished_seq == finished_seq
                && !snap.is_loaded
                && snap.track_key.is_some();
            snap.is_playing = false;
            snap.is_loaded = false;
            if !preserve_finished {
                snap.position_secs = 0.0;
                snap.duration_secs = 0.0;
            }
            snap.volume = volume;
        }
        if clear_finished_sink {
            sink = None;
        }

        if should_wake {
            notify_wake(&wake);
        }
    }
}

const STREAM_META_CID_CAP: usize = 512;
const STREAM_META_URL_CAP: usize = 128;
const STREAM_URL_FALLBACK_TTL_SECS: u64 = 45 * 60;
const STREAM_URL_SAFETY_MARGIN_SECS: u64 = 120;

#[derive(Clone)]
struct CachedStreamEntry {
    info: AudioStreamInfo,
    expires_at: u64,
    seq: u64,
    fetch_gen: u64,
}

type CidCache = HashMap<Arc<str>, HashMap<u32, (u64, u64, String, u64)>>;
type StreamCache = HashMap<Arc<str>, HashMap<(u64, AudioQuality), CachedStreamEntry>>;

#[derive(Default)]
struct StreamMetaInner {
    seq: u64,
    cid_count: usize,
    stream_count: usize,
    next_fetch_gen: u64,
    cids: CidCache,
    streams: StreamCache,
}

fn evict_oldest_cid(cids: &mut CidCache) {
    let oldest = cids
        .iter()
        .flat_map(|(bvid, pages)| {
            pages
                .iter()
                .map(move |(page, entry)| (entry.3, Arc::clone(bvid), *page))
        })
        .min_by_key(|(seq, _, _)| *seq)
        .map(|(_, bvid, page)| (bvid, page));
    if let Some((bvid, page)) = oldest
        && let Some(pages) = cids.get_mut(bvid.as_ref())
    {
        pages.remove(&page);
        if pages.is_empty() {
            cids.remove(bvid.as_ref());
        }
    }
}

fn evict_oldest_stream(streams: &mut StreamCache) {
    let oldest = streams
        .iter()
        .flat_map(|(bvid, per_bvid)| {
            per_bvid
                .iter()
                .map(move |(key, entry)| (entry.seq, Arc::clone(bvid), *key))
        })
        .min_by_key(|(seq, _, _)| *seq)
        .map(|(_, bvid, key)| (bvid, key));
    if let Some((bvid, key)) = oldest
        && let Some(per_bvid) = streams.get_mut(bvid.as_ref())
    {
        per_bvid.remove(&key);
        if per_bvid.is_empty() {
            streams.remove(bvid.as_ref());
        }
    }
}

/// Bounded RAM metadata cache, nested by BVID so lookups borrow `&str` keys without allocating:
/// - `bvid -> page -> (cid, duration_secs, cover_url)` (skips `/view` round-trip, 512-entry LRU)
/// - `bvid -> (cid, quality) -> AudioStreamInfo` (respects CDN `deadline`, skips `/playurl`
///   RTT, max 128 entries)
#[derive(Clone, Default)]
pub struct StreamMetaCache {
    inner: Arc<Mutex<StreamMetaInner>>,
}

impl StreamMetaCache {
    pub fn cached_cid(&self, bvid: &str, page: u32) -> Option<(u64, u64, String)> {
        let page = page.max(1);
        let mut guard = self.inner.lock().ok()?;
        guard.seq = guard.seq.wrapping_add(1);
        let seq = guard.seq;
        let entry = guard.cids.get_mut(bvid)?.get_mut(&page)?;
        entry.3 = seq;
        Some((entry.0, entry.1, entry.2.clone()))
    }

    pub fn put_cid(
        &self,
        bvid: String,
        page: u32,
        cid: u64,
        duration_secs: u64,
        cover_url: String,
    ) {
        if cid == 0 {
            return;
        }
        let page = page.max(1);
        if let Ok(mut guard) = self.inner.lock() {
            guard.seq = guard.seq.wrapping_add(1);
            let seq = guard.seq;
            let entry = (cid, duration_secs, cover_url, seq);
            let StreamMetaInner {
                cids, cid_count, ..
            } = &mut *guard;
            let known = cids
                .get(bvid.as_str())
                .is_some_and(|pages| pages.contains_key(&page));
            if !known && *cid_count >= STREAM_META_CID_CAP {
                evict_oldest_cid(cids);
                *cid_count = cid_count.saturating_sub(1);
            }
            if !known {
                *cid_count += 1;
            }
            if let Some(pages) = cids.get_mut(bvid.as_str()) {
                pages.insert(page, entry);
            } else {
                cids.insert(Arc::from(bvid), HashMap::from([(page, entry)]));
            }
        }
    }

    fn next_fetch_gen(&self) -> u64 {
        match self.inner.lock() {
            Ok(mut guard) => {
                guard.next_fetch_gen = guard.next_fetch_gen.wrapping_add(1);
                guard.next_fetch_gen
            }
            Err(_) => 0,
        }
    }

    pub async fn stream_or_fetch(
        &self,
        bili: &BiliClient,
        bvid: &str,
        cid: u64,
        quality: AudioQuality,
    ) -> Result<AudioStreamInfo> {
        let fetch_gen = self.next_fetch_gen();
        if let Some(info) = self.cached_stream(bvid, cid, quality) {
            return Ok(info);
        }
        let info = bili.fetch_audio_stream(bvid, cid, quality).await?;
        self.put_stream_with_gen(bvid.to_string(), cid, quality, info.clone(), fetch_gen);
        Ok(info)
    }

    pub fn cached_stream(
        &self,
        bvid: &str,
        cid: u64,
        quality: AudioQuality,
    ) -> Option<AudioStreamInfo> {
        let now = now_unix_secs();
        let mut guard = self.inner.lock().ok()?;
        let expired = guard
            .streams
            .get(bvid)
            .and_then(|per_bvid| per_bvid.get(&(cid, quality)))
            .is_some_and(|e| now.saturating_add(STREAM_URL_SAFETY_MARGIN_SECS) >= e.expires_at);
        if expired {
            let StreamMetaInner {
                streams,
                stream_count,
                ..
            } = &mut *guard;
            let empty = if let Some(per_bvid) = streams.get_mut(bvid) {
                let removed = per_bvid.remove(&(cid, quality)).is_some();
                if removed {
                    *stream_count = stream_count.saturating_sub(1);
                }
                per_bvid.is_empty()
            } else {
                false
            };
            if empty {
                streams.remove(bvid);
            }
            return None;
        }
        guard.seq = guard.seq.wrapping_add(1);
        let seq = guard.seq;
        let entry = guard.streams.get_mut(bvid)?.get_mut(&(cid, quality))?;
        entry.seq = seq;
        Some(entry.info.clone())
    }

    pub fn put_stream(&self, bvid: String, cid: u64, quality: AudioQuality, info: AudioStreamInfo) {
        let fetch_gen = self.next_fetch_gen();
        self.put_stream_with_gen(bvid, cid, quality, info, fetch_gen);
    }

    fn put_stream_with_gen(
        &self,
        bvid: String,
        cid: u64,
        quality: AudioQuality,
        info: AudioStreamInfo,
        fetch_gen: u64,
    ) {
        let now = now_unix_secs();
        let expires_at = info
            .urls
            .first()
            .and_then(|u| parse_url_deadline(u))
            .unwrap_or_else(|| now.saturating_add(STREAM_URL_FALLBACK_TTL_SECS));
        if let Ok(mut guard) = self.inner.lock() {
            let key = (cid, quality);
            if guard
                .streams
                .get(bvid.as_str())
                .and_then(|per_bvid| per_bvid.get(&key))
                .is_some_and(|existing| existing.fetch_gen > fetch_gen)
            {
                return;
            }
            guard.seq = guard.seq.wrapping_add(1);
            let seq = guard.seq;
            let entry = CachedStreamEntry {
                info,
                expires_at,
                seq,
                fetch_gen,
            };
            let StreamMetaInner {
                streams,
                stream_count,
                ..
            } = &mut *guard;
            let known = streams
                .get(bvid.as_str())
                .is_some_and(|per_bvid| per_bvid.contains_key(&key));
            if !known && *stream_count >= STREAM_META_URL_CAP {
                evict_oldest_stream(streams);
                *stream_count = stream_count.saturating_sub(1);
            }
            if !known {
                *stream_count += 1;
            }
            if let Some(per_bvid) = streams.get_mut(bvid.as_str()) {
                per_bvid.insert(key, entry);
            } else {
                streams.insert(Arc::from(bvid), HashMap::from([(key, entry)]));
            }
        }
    }

    pub fn invalidate_stream(&self, bvid: &str, cid: u64, quality: AudioQuality) {
        if let Ok(mut guard) = self.inner.lock() {
            let StreamMetaInner {
                streams,
                stream_count,
                ..
            } = &mut *guard;
            let empty = if let Some(per_bvid) = streams.get_mut(bvid) {
                let removed = per_bvid.remove(&(cid, quality)).is_some();
                if removed {
                    *stream_count = stream_count.saturating_sub(1);
                }
                per_bvid.is_empty()
            } else {
                false
            };
            if empty {
                streams.remove(bvid);
            }
        }
    }

    pub fn clear(&self) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.cids.clear();
            guard.streams.clear();
            guard.cid_count = 0;
            guard.stream_count = 0;
        }
    }
}

/// Parses Bilibili CDN URL expiry (`deadline=<unix>` or `e=<unix>`).
pub fn parse_url_deadline(url: &str) -> Option<u64> {
    let query = url.split_once('?')?.1;
    for pair in query.split('&') {
        let Some((k, v)) = pair.split_once('=') else {
            continue;
        };
        if (k == "deadline" || k == "e")
            && let Ok(ts) = v.parse::<u64>()
            && ts > 1_700_000_000
        {
            return Some(ts);
        }
    }
    None
}

pub fn stream_ext_from_mime(mime_type: &str) -> &'static str {
    let mime_type = mime_type.to_ascii_lowercase();
    if mime_type.contains("flac") {
        "flac"
    } else if mime_type.contains("webm") {
        "webm"
    } else if mime_type.contains("ogg") {
        "ogg"
    } else {
        "m4a"
    }
}

/// Opens a true streaming HTTP Range [`ProgressiveStream`] with **0 disk audio files** and
/// **<= 2 MB RAM** (bounded 8 × 256 KB sliding window + pre-warmed CDN URL cache).
pub async fn open_accelerated_stream(
    bili: &BiliClient,
    meta_cache: &StreamMetaCache,
    rt: tokio::runtime::Handle,
    bvid: &str,
    cid: u64,
    quality: AudioQuality,
) -> Result<(ProgressiveStream, String)> {
    let stream_info = meta_cache.stream_or_fetch(bili, bvid, cid, quality).await?;

    match start_streaming_audio(bili, &rt, &stream_info.urls, &stream_info.mime_type).await {
        Ok(stream) => Ok((stream, stream_info.quality_label)),
        Err(first_err) => {
            meta_cache.invalidate_stream(bvid, cid, quality);
            let fresh = match bili.fetch_audio_stream(bvid, cid, quality).await {
                Ok(info) => info,
                Err(err) => {
                    return Err(err.context(format!("initial stream failed: {first_err:#}")));
                }
            };
            meta_cache.put_stream(bvid.to_string(), cid, quality, fresh.clone());
            match start_streaming_audio(bili, &rt, &fresh.urls, &fresh.mime_type).await {
                Ok(stream) => Ok((stream, fresh.quality_label)),
                Err(err) => {
                    // Don't leave a URL that just failed cached until its deadline.
                    meta_cache.invalidate_stream(bvid, cid, quality);
                    Err(err)
                }
            }
        }
    }
}

/// Opens an audio stream trying CDN mirrors in priority order.
/// Standard-size tracks (<= 20 MB) stream over a single continuous GET socket with 48 KB bootstrap
/// for minimal cold-start latency; oversized streams (> 20 MB) switch to bounded Range streaming.
async fn try_open_range_stream(
    bili: &BiliClient,
    rt: &tokio::runtime::Handle,
    url: &str,
    ext_hint: &str,
) -> Result<Option<ProgressiveStream>> {
    let first_range = format!("bytes=0-{}", RANGE_CHUNK_SIZE - 1);
    let resp = tokio::time::timeout(
        CDN_CONNECT_TIMEOUT,
        cdn_get(bili, url, Some(&first_range)).send(),
    )
    .await
    .map_err(|_| anyhow::anyhow!("{}", t!("err-audio-connect-timeout")))??;
    if resp.status() != StatusCode::PARTIAL_CONTENT {
        return Ok(None);
    }
    let Some(content_range) = resp
        .headers()
        .get(CONTENT_RANGE)
        .and_then(|v| v.to_str().ok())
    else {
        return Ok(None);
    };
    let Some(total_len) = parse_content_range_total(content_range).filter(|&n| n > 1024) else {
        return Ok(None);
    };
    if !parse_content_range_bounds(content_range).is_some_and(|(s, _, _)| s == 0) {
        bail!("{}", t!("err-audio-range-invalid"));
    }
    let first_chunk = tokio::time::timeout(
        Duration::from_secs(12),
        read_body_limited(resp, RANGE_CHUNK_SIZE as usize),
    )
    .await
    .map_err(|_| anyhow::anyhow!("{}", t!("err-audio-bootstrap-timeout")))??;
    if first_chunk.is_empty() {
        bail!("{}", t!("err-audio-first-chunk-empty"));
    }
    let mut chunk0 = first_chunk;
    let expected_chunk0 = total_len.min(RANGE_CHUNK_SIZE) as usize;
    if chunk0.len() < expected_chunk0 {
        let rest = fetch_range_bytes(
            bili,
            url,
            chunk0.len() as u64,
            expected_chunk0 as u64 - 1,
            None,
            None,
        )
        .await?;
        chunk0.extend_from_slice(&rest);
    }
    if chunk0.len() < expected_chunk0 {
        bail!("{}", t!("err-audio-chunk-fetch"));
    }
    let rs = RangeStream::new(bili.clone(), rt.clone(), url.to_string(), total_len, chunk0);
    Ok(Some(ProgressiveStream::from_range(rs, ext_hint)))
}

async fn open_cdn_get(bili: &BiliClient, url: &str) -> Result<reqwest::Response> {
    let resp = tokio::time::timeout(CDN_CONNECT_TIMEOUT, cdn_get(bili, url, None).send())
        .await
        .map_err(|_| anyhow::anyhow!("{}", t!("err-audio-connect-timeout")))??;
    if !resp.status().is_success() {
        let status = resp.status().to_string();
        bail!("{}", t!("err-audio-cdn-http", status = status.as_str()));
    }
    Ok(resp)
}

async fn start_streaming_audio(
    bili: &BiliClient,
    rt: &tokio::runtime::Handle,
    urls: &[String],
    mime_type: &str,
) -> Result<ProgressiveStream> {
    let ext_hint = stream_ext_from_mime(mime_type);
    let mut last_err: Option<anyhow::Error> = None;

    for url in urls {
        // Hi-Res FLAC streams are typically > 20 MB; open RangeStream directly to avoid a
        // wasted GET round-trip.
        if ext_hint == "flac" {
            match try_open_range_stream(bili, rt, url, ext_hint).await {
                Ok(Some(stream)) => return Ok(stream),
                Ok(None) => {}
                Err(e) => {
                    last_err = Some(e);
                    continue;
                }
            }
        }

        let mut resp = match open_cdn_get(bili, url).await {
            Ok(r) => r,
            Err(e) => {
                last_err = Some(e);
                continue;
            }
        };

        let content_len = resp.content_length();
        if content_len.is_none_or(|n| n > PROGRESSIVE_DIRECT_MAX_BYTES) {
            drop(resp);
            match try_open_range_stream(bili, rt, url, ext_hint).await {
                Ok(Some(stream)) => return Ok(stream),
                Ok(None) => {
                    // Range unsupported; fall back to streaming over a fresh GET connection.
                    resp = match open_cdn_get(bili, url).await {
                        Ok(r) => r,
                        Err(e) => {
                            last_err = Some(e);
                            continue;
                        }
                    };
                }
                Err(e) => {
                    last_err = Some(e);
                    continue;
                }
            }
        }

        let expected_len = resp.content_length();
        let (writer, stream) = ProgressiveStream::pair(expected_len, ext_hint);
        let mut buffered: u64 = 0;
        let mut eof = false;
        let mut bootstrap_err: Option<anyhow::Error> = None;

        while buffered < STREAM_BOOTSTRAP_BYTES as u64 {
            match tokio::time::timeout(CDN_CONNECT_TIMEOUT, resp.chunk()).await {
                Ok(Ok(Some(chunk))) => {
                    if !writer.push(&chunk) {
                        eof = true;
                        break;
                    }
                    buffered += chunk.len() as u64;
                }
                Ok(Ok(None)) => {
                    eof = true;
                    break;
                }
                Ok(Err(e)) => {
                    bootstrap_err = Some(e.into());
                    break;
                }
                Err(_) => {
                    bootstrap_err = Some(anyhow::anyhow!("{}", t!("err-audio-bootstrap-timeout")));
                    break;
                }
            }
        }
        if let Some(err) = bootstrap_err {
            writer.fail(err.to_string());
            last_err = Some(err);
            continue;
        }
        if eof && expected_len.is_some_and(|exp| buffered < exp) {
            let err = anyhow::anyhow!("{}", t!("err-audio-chunk-fetch"));
            writer.fail(err.to_string());
            last_err = Some(err);
            continue;
        }
        if buffered <= 1024 && eof {
            last_err = Some(anyhow::anyhow!(
                "{}",
                t!("err-audio-stream-too-small", bytes = buffered as i64)
            ));
            continue;
        }
        if eof {
            writer.finish();
            return Ok(stream);
        }
        rt.spawn(async move {
            let mut total_written = buffered;
            let cancel = Arc::clone(writer.cancel_notify());
            loop {
                if writer.is_cancelled() {
                    return;
                }
                let next_chunk = tokio::select! {
                    biased;
                    _ = cancel.notified() => return,
                    res = resp.chunk() => res,
                };
                match next_chunk {
                    Ok(Some(chunk)) => {
                        total_written += chunk.len() as u64;
                        if !writer.push(&chunk) {
                            return;
                        }
                    }
                    Ok(None) => {
                        if expected_len.is_some_and(|exp| total_written < exp) {
                            writer.fail(t!("err-audio-chunk-fetch").to_string());
                        } else {
                            writer.finish();
                        }
                        return;
                    }
                    Err(e) => {
                        writer.fail(e.to_string());
                        return;
                    }
                }
            }
        });
        return Ok(stream);
    }

    match last_err {
        Some(e) => {
            let err = e.to_string();
            bail!("{}", t!("err-audio-stream-failed", err = err.as_str()))
        }
        None => bail!("{}", t!("err-audio-no-url")),
    }
}

fn unique_download_path(dest_path: &Path) -> std::path::PathBuf {
    if !dest_path.exists() {
        return dest_path.to_path_buf();
    }
    let stem = dest_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("track");
    let ext = dest_path.extension().and_then(|s| s.to_str()).unwrap_or("");
    for idx in 2..1000 {
        let candidate = if ext.is_empty() {
            dest_path.with_file_name(format!("{stem} ({idx})"))
        } else {
            dest_path.with_file_name(format!("{stem} ({idx}).{ext}"))
        };
        if !candidate.exists() {
            return candidate;
        }
    }
    let stamp = format!(
        "{}.{}",
        now_unix_secs(),
        DOWNLOAD_PART_SEQ.fetch_add(1, Ordering::Relaxed)
    );
    if ext.is_empty() {
        dest_path.with_file_name(format!("{stem} ({stamp})"))
    } else {
        dest_path.with_file_name(format!("{stem} ({stamp}).{ext}"))
    }
}

async fn remove_part_file_async(path: &Path) {
    let path = path.to_path_buf();
    let _ = tokio::task::spawn_blocking(move || fs::remove_file(path)).await;
}

/// Removes an in-progress `.part` file unless every clone has been disarmed.
///
/// The writer task and the download coordinator each hold a clone, so the file survives normal
/// hand-off and is deleted only after the last holder goes away without a successful commit. That
/// covers a dropped coordinator future (download cancelled while the writer still runs) as well as
/// a writer error, without leaking `.part` files on Windows.
#[derive(Clone)]
struct PartFileGuard {
    inner: Arc<PartFileGuardInner>,
}

struct PartFileGuardInner {
    path: std::path::PathBuf,
    armed: std::sync::atomic::AtomicBool,
}

impl PartFileGuard {
    fn new(path: std::path::PathBuf) -> Self {
        Self {
            inner: Arc::new(PartFileGuardInner {
                path,
                armed: std::sync::atomic::AtomicBool::new(true),
            }),
        }
    }

    fn disarm(&self) {
        self.inner
            .armed
            .store(false, std::sync::atomic::Ordering::Relaxed);
    }
}

impl Drop for PartFileGuardInner {
    fn drop(&mut self) {
        if self.armed.load(std::sync::atomic::Ordering::Relaxed) {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Removes leftover `*.part.<pid>.<seq>` downloads from a previous run.
///
/// A crash or power loss can strand partial files because cleanup is best-effort; the app is
/// single-instance, so any matching file in the downloads directory is stale at startup.
/// Only names with the numeric `.part.<pid>.<seq>` suffix generated by `download_audio_to_file`
/// are removed, so completed downloads or unrelated user files containing `.part.` are left alone.
pub fn cleanup_stale_download_parts(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let Some((_, suffix)) = name.rsplit_once(".part.") else {
            continue;
        };
        let Some((pid, seq)) = suffix.split_once('.') else {
            continue;
        };
        let numeric = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
        if numeric(pid) && numeric(seq) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// Streams an audio track from Bilibili CDN directly to `dest_path` using a 64 KB `BufWriter`
/// on a blocking worker thread and atomic unique `.part.<pid>.<seq>` rename (constant RAM usage).
/// Returns `(bytes, final_path)`.
pub async fn download_audio_to_file(
    bili: &BiliClient,
    urls: &[String],
    dest_path: &Path,
    cancel: Option<&DownloadCancel>,
) -> Result<(u64, std::path::PathBuf)> {
    let dest_owned = dest_path.to_path_buf();
    if let Some(parent) = dest_owned.parent().map(Path::to_path_buf) {
        tokio::task::spawn_blocking(move || fs::create_dir_all(&parent))
            .await
            .map_err(|e| anyhow::anyhow!(e))?
            .with_context(|| t!("err-download-dir-create").to_string())?;
    }

    let cancelled = || cancel.is_some_and(DownloadCancel::is_cancelled);
    if let Some(c) = cancel {
        c.touch();
    }
    if cancelled() {
        bail!("{}", t!("err-download-cancelled"));
    }

    let mut last_err: Option<anyhow::Error> = None;

    for url in urls {
        if cancelled() {
            bail!("{}", t!("err-download-cancelled"));
        }
        let conn = match cancel {
            Some(c) => tokio::select! {
                biased;
                _ = c.cancelled() => {
                    bail!("{}", t!("err-download-cancelled"));
                }
                r = open_cdn_get(bili, url) => r,
            },
            None => open_cdn_get(bili, url).await,
        };
        match conn {
            Ok(mut resp) => {
                if let Some(c) = cancel {
                    c.touch();
                }
                let expected_len = resp.content_length();
                let mut part_os = dest_owned.as_os_str().to_os_string();
                let seq = DOWNLOAD_PART_SEQ.fetch_add(1, Ordering::Relaxed);
                part_os.push(format!(".part.{}.{seq}", std::process::id()));
                let part_path = std::path::PathBuf::from(part_os);
                let part_guard = PartFileGuard::new(part_path.clone());
                let (chunk_tx, mut chunk_rx) = tokio::sync::mpsc::channel::<bytes::Bytes>(16);
                let writer_part = part_path.clone();
                let writer_guard = part_guard.clone();
                let writer_dest = dest_owned.clone();
                let writer_task =
                    tokio::task::spawn_blocking(move || -> Result<(u64, [u8; 8], usize)> {
                        let _guard = writer_guard;
                        let file = File::create(&writer_part)?;
                        let mut writer = BufWriter::with_capacity(64 * 1024, file);
                        let mut written: u64 = 0;
                        let mut head_magic = [0u8; 8];
                        let mut head_len = 0usize;
                        while let Some(chunk) = chunk_rx.blocking_recv() {
                            if head_len < head_magic.len() {
                                let copy = (head_magic.len() - head_len).min(chunk.len());
                                head_magic[head_len..head_len + copy]
                                    .copy_from_slice(&chunk[..copy]);
                                head_len += copy;
                            }
                            writer.write_all(&chunk)?;
                            written += chunk.len() as u64;
                        }
                        writer.flush()?;
                        drop(writer);
                        Ok((written, head_magic, head_len))
                    });

                let mut stream_err: Option<anyhow::Error> = None;
                let mut was_cancelled = false;
                let mut last_touch = Instant::now();
                loop {
                    let chunk_fut = tokio::time::timeout(Duration::from_secs(15), resp.chunk());
                    let timed = match cancel {
                        Some(c) => tokio::select! {
                            biased;
                            _ = c.cancelled() => {
                                was_cancelled = true;
                                break;
                            }
                            r = chunk_fut => r,
                        },
                        None => chunk_fut.await,
                    };
                    let next = match timed {
                        Ok(next) => next,
                        Err(_) => {
                            // A silently stalled connection must not keep the worker (and the
                            // "downloading" indicator) alive until the 30-minute reaper.
                            stream_err = Some(anyhow::anyhow!("{}", t!("err-audio-read-timeout")));
                            break;
                        }
                    };
                    match next.transpose() {
                        Some(Ok(chunk)) => {
                            if let Some(c) = cancel
                                && last_touch.elapsed() >= Duration::from_secs(1)
                            {
                                c.touch();
                                last_touch = Instant::now();
                            }
                            let sent_ok = match cancel {
                                Some(c) => {
                                    tokio::select! {
                                        biased;
                                        _ = c.cancelled() => {
                                            was_cancelled = true;
                                            break;
                                        }
                                        r = chunk_tx.send(chunk) => r.is_ok(),
                                    }
                                }
                                None => chunk_tx.send(chunk).await.is_ok(),
                            };
                            if !sent_ok {
                                break;
                            }
                        }
                        Some(Err(e)) => {
                            stream_err = Some(e.into());
                            break;
                        }
                        None => break,
                    }
                }
                drop(chunk_tx);

                let write_res = writer_task
                    .await
                    .map_err(|e| anyhow::anyhow!(e))
                    .and_then(|inner| inner);

                if was_cancelled || cancelled() {
                    remove_part_file_async(&part_path).await;
                    bail!("{}", t!("err-download-cancelled"));
                }

                if let Some(err) = stream_err {
                    remove_part_file_async(&part_path).await;
                    last_err = Some(err);
                    continue;
                }
                let (written, head_magic, head_len) = match write_res {
                    Ok(v) => v,
                    Err(e) => {
                        remove_part_file_async(&part_path).await;
                        last_err = Some(e);
                        continue;
                    }
                };

                if expected_len.is_some_and(|exp| written < exp) {
                    remove_part_file_async(&part_path).await;
                    last_err = Some(anyhow::anyhow!("{}", t!("err-audio-chunk-fetch")));
                    continue;
                }

                if cancelled() {
                    remove_part_file_async(&part_path).await;
                    bail!("{}", t!("err-download-cancelled"));
                }

                if written > 1024 {
                    let commit_part = part_path.clone();
                    let commit_guard = part_guard.clone();
                    let final_path =
                        tokio::task::spawn_blocking(move || -> Result<std::path::PathBuf> {
                            let adjusted_dest;
                            let target_dest = if writer_dest
                                .extension()
                                .and_then(|e| e.to_str())
                                .is_some_and(|ext| ext.eq_ignore_ascii_case("flac"))
                                && head_len >= 8
                                && &head_magic[4..8] == b"ftyp"
                            {
                                adjusted_dest = writer_dest.with_extension("m4a");
                                adjusted_dest.as_path()
                            } else {
                                writer_dest.as_path()
                            };
                            let _commit_lock = DOWNLOAD_COMMIT_LOCK
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            let final_path = unique_download_path(target_dest);
                            crate::storage::commit_temp_file(&commit_part, &final_path)
                                .with_context(|| t!("err-download-file-save").to_string())?;
                            commit_guard.disarm();
                            Ok(final_path)
                        })
                        .await
                        .map_err(|e| anyhow::anyhow!(e))??;
                    part_guard.disarm();
                    return Ok((written, final_path));
                }

                remove_part_file_async(&part_path).await;
                last_err = Some(anyhow::anyhow!(
                    "{}",
                    t!("err-audio-stream-too-small", bytes = written as i64)
                ));
            }
            Err(e) => {
                last_err = Some(e);
            }
        }
    }

    match last_err {
        Some(e) => {
            let err = e.to_string();
            bail!("{}", t!("err-download-failed", err = err.as_str()))
        }
        None => bail!("{}", t!("err-audio-no-url")),
    }
}

#[cfg(test)]
pub fn open_stream_decoder(stream: ProgressiveStream) -> Result<SymphoniaSource> {
    SymphoniaSource::open_stream(
        stream,
        Arc::new(Mutex::new(EqConfig::default())),
        Arc::new(AtomicU64::new(0)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_progressive_stream_read_seek_and_cancel() {
        let (writer, mut stream) = ProgressiveStream::pair(Some(10), "m4a");
        assert!(writer.push(b"hello"));
        let mut buf = [0u8; 5];
        assert_eq!(stream.read(&mut buf).unwrap(), 5);
        assert_eq!(&buf, b"hello");

        assert!(writer.push(b"world"));
        writer.finish();
        assert_eq!(stream.seek(SeekFrom::Start(2)).unwrap(), 2);
        let mut slice = [0u8; 4];
        assert_eq!(stream.read(&mut slice).unwrap(), 4);
        assert_eq!(&slice, b"llow");

        drop(stream);
        assert!(writer.is_cancelled());
        assert!(!writer.push(b"more"));
    }

    #[test]
    fn test_download_cancel_handle_is_shared() {
        let cancel = DownloadCancel::new();
        let clone = cancel.clone();
        assert!(!cancel.is_cancelled());
        clone.cancel();
        assert!(cancel.is_cancelled());
        // Idempotent.
        cancel.cancel();
        assert!(cancel.is_cancelled());
    }

    #[test]
    fn test_stream_ext_from_mime() {
        assert_eq!(stream_ext_from_mime("audio/flac"), "flac");
        assert_eq!(
            stream_ext_from_mime("application/octet-stream; FLAC"),
            "flac"
        );
        assert_eq!(stream_ext_from_mime("audio/webm"), "webm");
        assert_eq!(stream_ext_from_mime("audio/ogg"), "ogg");
        assert_eq!(stream_ext_from_mime("audio/ogg; codecs=opus"), "ogg");
        assert_eq!(stream_ext_from_mime("audio/mp4"), "m4a");
        assert_eq!(stream_ext_from_mime(""), "m4a");
    }

    #[test]
    fn test_parse_content_range_total() {
        assert_eq!(
            parse_content_range_total("bytes 0-262143/4567890"),
            Some(4_567_890)
        );
        assert_eq!(parse_content_range_total("bytes 0-100/*"), None);
        assert_eq!(parse_content_range_total("invalid"), None);
    }

    #[test]
    fn test_parse_content_range_bounds() {
        assert_eq!(
            parse_content_range_bounds("bytes 0-262143/4567890"),
            Some((0, 262_143, Some(4_567_890)))
        );
        assert_eq!(
            parse_content_range_bounds("bytes 262144-524287/*"),
            Some((262_144, 524_287, None))
        );
        assert_eq!(parse_content_range_bounds("bytes 100-50/200"), None);
        assert_eq!(parse_content_range_bounds("invalid"), None);
        assert_eq!(parse_content_range_bounds("bytes 0-100"), None);
    }

    #[test]
    fn test_parse_url_deadline() {
        assert_eq!(
            parse_url_deadline("https://upos.bilivideo.com/a.m4s?e=1797270000&os=upos"),
            Some(1797270000)
        );
        assert_eq!(
            parse_url_deadline("https://upos.bilivideo.com/a.m4s?deadline=1797288888&nbs=1"),
            Some(1797288888)
        );
        assert_eq!(parse_url_deadline("https://example.com/a.m4s"), None);
    }

    #[test]
    fn test_memory_seek_end_unsupported_when_unknown_len() {
        let (writer, mut stream) = ProgressiveStream::pair(None, "m4a");
        assert!(writer.push(b"abc"));
        let err = stream.seek(SeekFrom::End(0)).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::Unsupported);
    }

    #[test]
    fn test_stream_meta_cache_put_get_and_clear() {
        let cache = StreamMetaCache::default();
        cache.put_cid(
            "BV1test".to_string(),
            1,
            999,
            200,
            "https://img".to_string(),
        );
        cache.put_cid(
            "BV1test".to_string(),
            2,
            1002,
            240,
            "https://img2".to_string(),
        );
        assert_eq!(
            cache.cached_cid("BV1test", 1),
            Some((999, 200, "https://img".to_string()))
        );
        assert_eq!(
            cache.cached_cid("BV1test", 2),
            Some((1002, 240, "https://img2".to_string()))
        );

        let future_ts = now_unix_secs() + 3600;
        let info = AudioStreamInfo {
            urls: vec![format!("https://cdn/a.m4s?deadline={future_ts}")],
            bandwidth: 192_000,
            codec_id: 30280,
            quality_label: "HQ AAC 192 kbps".to_string(),
            mime_type: "audio/mp4".to_string(),
        };
        cache.put_stream("BV1test".to_string(), 999, AudioQuality::High, info);
        assert!(
            cache
                .cached_stream("BV1test", 999, AudioQuality::High)
                .is_some()
        );

        cache.clear();
        assert!(cache.cached_cid("BV1test", 1).is_none());
        assert!(
            cache
                .cached_stream("BV1test", 999, AudioQuality::High)
                .is_none()
        );
    }

    #[test]
    fn test_stream_meta_cache_eviction_counts_tracked() {
        let cache = StreamMetaCache::default();
        for i in 0..(STREAM_META_CID_CAP + 10) {
            cache.put_cid(format!("BV{i}"), 1, 100 + i as u64, 60, String::new());
        }
        {
            let guard = cache.inner.lock().unwrap();
            assert_eq!(guard.cid_count, STREAM_META_CID_CAP);
            assert_eq!(
                guard.cids.values().map(HashMap::len).sum::<usize>(),
                STREAM_META_CID_CAP
            );
        }
        assert!(cache.cached_cid("BV0", 1).is_none());
        assert!(
            cache
                .cached_cid(&format!("BV{}", STREAM_META_CID_CAP + 9), 1)
                .is_some()
        );
        // Re-putting an existing key must not inflate the entry count.
        cache.put_cid("BV0".to_string(), 1, 100, 60, String::new());
        assert_eq!(cache.inner.lock().unwrap().cid_count, STREAM_META_CID_CAP);
    }

    #[test]
    fn test_part_guard_and_stale_part_cleanup() {
        let dir = std::env::temp_dir().join(format!(
            "blm-rs-parts-{}-{}",
            std::process::id(),
            DOWNLOAD_PART_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).unwrap();
        let part = dir.join("audio.m4a.part.1");
        fs::write(&part, b"tmp").unwrap();
        {
            let guard = PartFileGuard::new(part.clone());
            assert!(part.exists());
            drop(guard);
        }
        assert!(!part.exists(), "armed guard must delete its part file");

        let armed = dir.join("keep.m4a.part.99");
        fs::write(&armed, b"x").unwrap();
        let guard = PartFileGuard::new(armed.clone());
        guard.disarm();
        drop(guard);
        assert!(
            armed.exists(),
            "disarmed guard must not delete committed part"
        );

        let stale = dir.join("old.m4a.part.4242.5");
        let unrelated = dir.join("note.txt");
        let title_part = dir.join("song.part.1.m4a");
        let odd_part = dir.join("mix.part.bar");
        fs::write(&stale, b"old").unwrap();
        fs::write(&unrelated, b"keep").unwrap();
        fs::write(&title_part, b"keep").unwrap();
        fs::write(&odd_part, b"keep").unwrap();
        cleanup_stale_download_parts(&dir);
        assert!(!stale.exists());
        assert!(armed.exists(), "single-number suffix is not a temp part");
        assert!(unrelated.exists());
        assert!(
            title_part.exists(),
            "download title containing .part. preserved"
        );
        assert!(odd_part.exists(), "non-numeric .part suffix preserved");
        let _ = fs::remove_dir_all(&dir);
    }
}
