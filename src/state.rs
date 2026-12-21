//! Application state, async event loop, playback orchestration, and progress persistence.

use cpui::t;
use rand::RngExt;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use crate::audio::{
    AudioEngine, AudioSnapshot, DownloadCancel, PLAYBACK_PROGRESS_INTERVAL, StreamMetaCache,
    SymphoniaSource, download_audio_to_file, open_accelerated_stream, stream_ext_from_mime,
};

/// Spinner animation cadence while a loading state is active.
const SPINNER_REPAINT_INTERVAL: Duration = Duration::from_millis(33);
use crate::bili::api::{FavImportInput, VideoInput, parse_fav_import_input, parse_video_input};
use crate::bili::auth::{QrPollStatus, QrSession};
use crate::bili::{BiliClient, WbiKeys};
use crate::covers::CoverCache;
use crate::i18n::{install as install_i18n, repeat_mode_msg};
use crate::lyrics::{
    LyricCandidate, LyricStatus, LyricsDoc, extract_song_query, resolve_candidate_lyrics,
    search_lyrics_candidates_with_error,
};
use crate::models::{
    BiliUser, ChartPeriod, DiscoverSource, DownloadRecord, FavFolder, Playlist, RepeatMode,
    SearchItem, Track, VideoDetail, sanitize_cover_url,
};
use crate::storage::{
    AppStorage, LoadIssueKind, LoadReport, PersistedData, SaveMask, SavePatch, SliceSaveRefused,
    now_unix_secs, sanitize_download_filename,
};
use crate::wake::{WakeCallback, WakeSlot, new_wake_slot, notify_wake};

#[derive(Clone)]
struct EventSender {
    tx: mpsc::Sender<AsyncEvent>,
    wake: WakeSlot,
}

impl EventSender {
    fn send(&self, ev: AsyncEvent) {
        if self.tx.send(ev).is_ok() {
            notify_wake(&self.wake);
        }
    }
}

/// Upper bound on how long a download indicator may linger without a completion event.
const DOWNLOAD_KEY_STALE_TTL: Duration = Duration::from_secs(30 * 60);

const REMOVE_ATTEMPTS: u32 = 25;
const REMOVE_RETRY_DELAY: Duration = Duration::from_millis(200);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NavTab {
    #[default]
    Discover,
    Search,
    VideoDetail,
    NowPlaying,
    Playlists,
    BiliFavs,
    History,
    Queue,
    Downloads,
    Equalizer,
    Settings,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum PlaylistSelection {
    #[default]
    Favorites,
    Playlist(String),
}

pub(crate) type VerifiedCookieLogin = (BiliUser, HashMap<String, String>, Option<WbiKeys>);

pub enum AsyncEvent {
    DiscoverLoaded {
        request_id: u64,
        source: DiscoverSource,
        period_idx: usize,
        result: Result<(Option<Vec<ChartPeriod>>, Vec<SearchItem>), String>,
    },
    SearchLoaded {
        request_id: u64,
        query: String,
        page: u32,
        result: Result<(Vec<SearchItem>, bool), String>,
    },
    VideoDetailLoaded {
        request_id: u64,
        auto_play_index: Option<usize>,
        result: Result<VideoDetail, String>,
    },
    CacheCleared,
    AudioReady {
        request_id: u64,
        track: Track,
        decoder: Box<SymphoniaSource>,
        quality_label: String,
        local_path: Option<PathBuf>,
    },
    AudioFailed {
        request_id: u64,
        error: String,
    },
    NavUserChecked {
        auth_epoch: u64,
        result: Result<(Option<BiliUser>, HashMap<String, String>), String>,
    },
    QrGenerated {
        request_id: u64,
        result: Result<QrSession, String>,
    },
    QrPolled {
        request_id: u64,
        result: Result<(QrPollStatus, HashMap<String, String>), String>,
    },
    CookieLoginDone {
        auth_epoch: u64,
        result: Result<VerifiedCookieLogin, String>,
    },
    FavFoldersLoaded {
        request_id: u64,
        auth_epoch: u64,
        is_own: bool,
        silent: bool,
        result: Result<Vec<FavFolder>, String>,
    },
    FavTracksLoaded {
        request_id: u64,
        folder_id: u64,
        page: u32,
        result: Result<(Vec<Track>, bool), String>,
    },
    PublicFavImported {
        request_id: u64,
        auth_epoch: u64,
        folder_id: u64,
        link_folder: bool,
        result: Result<(String, Vec<Track>), String>,
    },
    FavSyncPulled {
        auth_epoch: u64,
        playlist_id: String,
        result: Result<(String, Vec<Track>), String>,
    },
    FavDealFinished {
        auth_epoch: u64,
        added: bool,
        result: Result<(), String>,
    },
    PlaylistExportedToBili {
        auth_epoch: u64,
        playlist_id: String,
        is_new_folder: bool,
        link_after: bool,
        result: Result<(FavFolder, usize, usize), String>,
    },
    PlaylistsExported {
        count: usize,
        path: String,
        result: Result<(), String>,
    },
    PlaylistsImported(Result<Vec<Playlist>, String>),
    DownloadFinished {
        key: (String, u32),
        token: u64,
        result: Result<DownloadRecord, String>,
    },
    DownloadDeleted {
        key: String,
        file_path: String,
        file_name: String,
        result: Result<(), String>,
    },
    /// Files that remained locked after the initial removal retry window; requeued so they can be
    /// retried on the next playback switch, download completion, or shutdown.
    RemovalRetry(Vec<PathBuf>),
    LyricsAutoLoaded {
        request_id: u64,
        query: String,
        candidates: Vec<LyricCandidate>,
        doc: Option<LyricsDoc>,
        error: Option<String>,
    },
    LyricsSearchLoaded {
        request_id: u64,
        candidates: Vec<LyricCandidate>,
        error: Option<String>,
    },
    LyricsCandidateApplied {
        request_id: u64,
        result: Result<LyricsDoc, String>,
    },
    SystemFontsLoaded(Vec<String>),
    HotWordsLoaded(Result<Vec<String>, String>),
    UpdateChecked(Result<Option<crate::update::ReleaseInfo>, String>),
}

/// Status of the on-demand "check for updates" action shown in the About card.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum UpdateCheck {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available {
        version: String,
        url: String,
    },
    Failed(String),
}

pub struct AppState {
    rt_owner: Option<tokio::runtime::Runtime>,
    pub rt: tokio::runtime::Handle,
    pub bili: BiliClient,
    pub audio: AudioEngine,
    pub storage: AppStorage,
    pub covers: CoverCache,
    pub persisted: PersistedData,

    evt_tx: EventSender,
    evt_rx: mpsc::Receiver<AsyncEvent>,
    wake: WakeSlot,

    pub active_tab: NavTab,
    pub playback_request_id: u64,
    active_playback_req: Arc<AtomicU64>,
    pub queue: Vec<Track>,
    pub current_index: Option<usize>,
    pending_next_index: Option<usize>,
    pub current_track: Option<Track>,
    pub current_quality_label: String,
    /// Path of the local file backing the current playback, if any. Used to defer deletion of a
    /// re-downloaded file until the audio thread releases its handle (Windows file locking).
    current_local_path: Option<PathBuf>,
    /// Stale download files awaiting removal once playback no longer holds them open.
    pending_removals: Vec<PathBuf>,
    pub loading_track: bool,
    pub last_finished_seq: u64,
    expected_audio_load_seq: u64,
    pub audio_snap: AudioSnapshot,

    pub discover_source: DiscoverSource,
    pub discover_items: Vec<SearchItem>,
    pub music_center_hot: Vec<SearchItem>,
    pub music_center_hot_periods: Vec<ChartPeriod>,
    pub music_center_hot_period_idx: usize,
    pub music_center_orig: Vec<SearchItem>,
    pub music_center_orig_periods: Vec<ChartPeriod>,
    pub music_center_orig_period_idx: usize,
    pub music_channel_items: Vec<SearchItem>,
    pub music_channel_display_id: u32,
    pub discover_loading: bool,
    discover_request_id: u64,
    pub stream_meta: StreamMetaCache,

    pub search_input: String,
    pub search_query: String,
    pub search_results: Vec<SearchItem>,
    pub search_page: u32,
    pub search_has_more: bool,
    pub search_loading: bool,
    pub search_error: Option<String>,
    /// Live trending search keywords fetched from Bilibili for the search box.
    pub hot_words: Vec<String>,
    hot_words_loading: bool,
    hot_words_fetched_at: Option<Instant>,
    /// Result of the most recent manual update check.
    pub update_check: UpdateCheck,
    pub cache_clearing: bool,
    search_request_id: u64,

    pub selected_video: Option<VideoDetail>,
    pub selected_video_tracks: Vec<Track>,
    pub video_loading: bool,
    pub video_error: Option<String>,
    pub video_retry_input: Option<VideoInput>,
    video_request_id: u64,

    pub user: Option<BiliUser>,
    pub bili_fav_folders: Vec<FavFolder>,
    pub bili_own_fav_folders: Vec<FavFolder>,
    pub selected_fav_folder_id: Option<u64>,
    pub bili_fav_tracks: Vec<Track>,
    pub bili_fav_folders_loading: bool,
    pub bili_fav_tracks_loading: bool,
    pub bili_fav_has_more: bool,
    pub bili_fav_page: u32,
    pub fav_tracks_request_id: u64,
    own_fav_folders_request_id: u64,
    public_fav_folders_request_id: u64,
    viewing_own_fav_folders: bool,
    public_fav_mid: Option<u64>,
    pub fav_import_input: String,
    pub fav_importing: bool,
    fav_import_request_id: u64,
    pub fav_syncing: bool,
    pub fav_syncing_playlist: Option<String>,

    pub playlist_selection: PlaylistSelection,
    pub new_playlist_name: String,
    pub add_to_playlist_target: Option<Track>,

    auth_epoch: u64,
    pub qr_modal_open: bool,
    pub qr_poll_active: bool,
    pub qr_request_id: u64,
    pub qr_session: Option<QrSession>,
    pub qr_status_text: String,
    pub qr_last_poll: Instant,
    qr_poll_inflight: bool,
    pub cookie_login_input: String,
    pub cookie_login_busy: bool,
    pub cookie_login_status: String,
    /// True while an async nav-user check is in flight (used to bridge the QR success frame gap).
    pub nav_check_pending: bool,
    login_retry_at: Option<Instant>,
    login_retry_attempts: u32,

    pub pending_toasts: Vec<String>,
    pub muted: bool,
    pub pre_mute_volume: f32,
    /// Lowercased BVID -> page -> start time, so download indicators are O(1) lookups and
    /// entries are pruned if a worker task dies without reporting back.
    pub downloading_keys: HashMap<String, HashMap<u32, Instant>>,
    /// Active download cancellation handles keyed like `downloading_keys`.
    download_cancels: HashMap<(String, u32), DownloadCancel>,
    download_tokens: HashMap<(String, u32), u64>,
    next_download_token: u64,
    fav_index: HashMap<String, Vec<(u32, u64)>>,
    pub lyric_request_id: u64,
    pub lyric_status: LyricStatus,
    /// Status to restore if an explicitly chosen lyric candidate fails to resolve.
    lyric_previous_status: Option<LyricStatus>,
    pub lyric_query_input: String,
    pub lyric_candidates: Vec<LyricCandidate>,
    pub lyric_searching: bool,
    pub lyric_full_view: bool,
    pub lyric_manual_open: bool,
    pub lyric_dismissed: bool,
    pub lyric_offsets: HashMap<String, f64>,
    current_lyric_offset_cached: f64,
    pub system_fonts: Vec<String>,
    system_fonts_requested: bool,
    lyric_cache: HashMap<String, Arc<LyricsDoc>>,
    lyric_cache_order: VecDeque<String>,
    history_dirty: bool,
    history_last_flush: Instant,
    save_seq: u64,
    pending_save: Arc<Mutex<([u64; 4], SaveMask)>>,
    save_tx: tokio::sync::mpsc::UnboundedSender<([u64; 4], SavePatch)>,
    // Keep last so background workers, storage, and SQLite handles close before cleanup.
    _test_temp_dir: TempDirGuard,
}

struct TempDirGuard(Option<PathBuf>);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        if let Some(dir) = self.0.take() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

#[derive(Debug, Clone)]
pub enum ExportBiliTarget {
    NewFolder {
        title: String,
        private: bool,
    },
    ExistingFolder {
        folder_id: u64,
        folder_title: String,
    },
}

fn ascii_lower_stack<'a>(s: &str, buf: &'a mut [u8; 32]) -> Option<&'a str> {
    let bytes = s.as_bytes();
    if bytes.len() > buf.len() {
        return None;
    }
    for (dst, &b) in buf.iter_mut().zip(bytes) {
        *dst = b.to_ascii_lowercase();
    }
    std::str::from_utf8(&buf[..bytes.len()]).ok()
}

#[derive(Default)]
struct SeenTrackKeys {
    resolved_cids: HashSet<u64>,
    unresolved_pages: HashSet<u32>,
    all_pages: HashSet<u32>,
}

fn collect_seen_tracks<'a>(
    tracks: impl Iterator<Item = &'a Track>,
) -> HashMap<String, SeenTrackKeys> {
    let (lower, upper) = tracks.size_hint();
    let mut seen: HashMap<String, SeenTrackKeys> = HashMap::with_capacity(upper.unwrap_or(lower));
    for t in tracks {
        let entry = seen.entry(t.bvid.to_ascii_lowercase()).or_default();
        let page = t.page.max(1);
        entry.all_pages.insert(page);
        if t.cid > 0 {
            entry.resolved_cids.insert(t.cid);
        } else {
            entry.unresolved_pages.insert(page);
        }
    }
    seen
}

fn insert_track_if_new(seen: &mut HashMap<String, SeenTrackKeys>, track: &Track) -> bool {
    let entry = seen.entry(track.bvid.to_ascii_lowercase()).or_default();
    let page = track.page.max(1);
    let is_dup = if track.cid > 0 {
        entry.resolved_cids.contains(&track.cid) || entry.unresolved_pages.contains(&page)
    } else {
        entry.all_pages.contains(&page)
    };
    if is_dup {
        return false;
    }
    entry.all_pages.insert(page);
    if track.cid > 0 {
        entry.resolved_cids.insert(track.cid);
    } else {
        entry.unresolved_pages.insert(page);
    }
    true
}

fn append_tracks_dedup(queue: &mut Vec<Track>, tracks: &[Track]) -> usize {
    let mut seen = collect_seen_tracks(queue.iter());
    let mut added = 0usize;
    for track in tracks {
        if insert_track_if_new(&mut seen, track) {
            queue.push(track.clone());
            added += 1;
        }
    }
    added
}

/// Merges freshly pulled remote favorites into a linked playlist without dropping
/// local-only entries or remote-only parts of multi-part videos.
fn merge_pulled_fav_tracks(local_tracks: &mut Vec<Track>, remote_tracks: Vec<Track>) -> usize {
    let mut seen = collect_seen_tracks(local_tracks.iter());
    for remote in remote_tracks {
        if insert_track_if_new(&mut seen, &remote) {
            local_tracks.push(remote);
        }
    }
    local_tracks.len()
}

fn lyric_track_key(track: &Track) -> String {
    format!("{}:p{}", track.bvid, track.page.max(1))
}

fn apply_detail_page_metadata(track: &mut Track, detail: &VideoDetail) {
    let page = detail
        .pages
        .iter()
        .find(|p| p.page == track.page)
        .or_else(|| detail.pages.first());
    if let Some(page) = page {
        // Keep `page` consistent with the selected detail page when falling back to page 1,
        // otherwise the track identity no longer matches the resolved cid.
        track.page = page.page.max(1);
        track.cid = page.cid;
        if track.duration_secs == 0 {
            track.duration_secs = page.duration_secs;
        }
        if track.cover_url.is_empty() {
            track.cover_url = detail.cover_url.clone();
        }
        if detail.pages.len() > 1 && track.part_title.is_none() {
            track.part_title = Some(page.part.clone());
        }
    }
}

fn remove_download_record(downloads: &mut Vec<DownloadRecord>, key: &str, file_path: &str) -> bool {
    let before = downloads.len();
    downloads.retain(|r| !(r.key == key && r.file_path == file_path));
    downloads.len() != before
}

async fn resolve_track_metadata(
    bili: &BiliClient,
    meta_cache: &StreamMetaCache,
    track: &mut Track,
) -> anyhow::Result<Option<String>> {
    if let Some((cid, dur, cover)) = meta_cache.cached_cid(&track.bvid, track.page) {
        if track.cid == 0 {
            track.cid = cid;
        }
        if track.duration_secs == 0 {
            track.duration_secs = dur;
        }
        if track.cover_url.is_empty() {
            track.cover_url = cover;
        }
    }
    if track.cid > 0 && track.duration_secs > 0 && !track.cover_url.is_empty() {
        return Ok(None);
    }

    let detail = bili
        .fetch_video_detail(&VideoInput::Bvid(track.bvid.clone()))
        .await?;
    if track.aid == 0 && detail.aid > 0 {
        track.aid = detail.aid;
    }
    for p in &detail.pages {
        meta_cache.put_cid(
            track.bvid.clone(),
            p.page,
            p.cid,
            p.duration_secs,
            detail.cover_url.clone(),
        );
    }
    apply_detail_page_metadata(track, &detail);
    let desc = detail.desc.trim();
    Ok((!desc.is_empty()).then(|| desc.to_string()))
}

async fn run_auto_lyrics_task(
    bili: BiliClient,
    tx: EventSender,
    req_id: u64,
    track_bg: Track,
    mut q: crate::lyrics::ExtractedSongQuery,
    prefetched_desc: Option<String>,
) {
    let mut fetched_desc = prefetched_desc.is_some();
    if !q.confident
        && !fetched_desc
        && let Ok(detail) = bili
            .fetch_video_detail(&VideoInput::Bvid(track_bg.bvid.clone()))
            .await
    {
        fetched_desc = true;
        if !detail.desc.trim().is_empty() {
            q = extract_song_query(&track_bg, Some(&detail.desc));
        }
    }
    let http = bili.plain_http();
    let mut last_error = None;
    let (mut candidates, error) = search_lyrics_candidates_with_error(
        http,
        &q.query,
        &q.title,
        &q.artist,
        track_bg.duration_secs,
    )
    .await;
    last_error = error.or(last_error);

    // If initial search missed and we haven't checked the video description yet, mine it now
    if candidates.is_empty()
        && !fetched_desc
        && let Ok(detail) = bili
            .fetch_video_detail(&VideoInput::Bvid(track_bg.bvid.clone()))
            .await
        && !detail.desc.trim().is_empty()
    {
        let q2 = extract_song_query(&track_bg, Some(&detail.desc));
        if q2.query != q.query {
            q = q2;
            let (next, error) = search_lyrics_candidates_with_error(
                http,
                &q.query,
                &q.title,
                &q.artist,
                track_bg.duration_secs,
            )
            .await;
            candidates = next;
            last_error = error.or(last_error);
        }
    }

    // Fallback: search by title alone if title + artist returned nothing
    if candidates.is_empty() && !q.title.is_empty() && q.title != q.query {
        let (next, error) = search_lyrics_candidates_with_error(
            http,
            &q.title,
            &q.title,
            &q.artist,
            track_bg.duration_secs,
        )
        .await;
        candidates = next;
        last_error = error.or(last_error);
    }

    let mut doc = None;
    let mut plain_fallback = None;
    let mut resolve_error: Option<String> = None;
    for cand in candidates.iter().take(5) {
        match resolve_candidate_lyrics(http, cand).await {
            Ok(loaded) => {
                if loaded.synced {
                    doc = Some(loaded);
                    break;
                }
                if plain_fallback.is_none() {
                    plain_fallback = Some(loaded);
                }
            }
            Err(err) => {
                resolve_error.get_or_insert_with(|| err.to_string());
            }
        }
    }
    if doc.is_none() {
        doc = plain_fallback;
    }
    if doc.is_none() && resolve_error.is_some() {
        // Candidates were found but every resolution failed; surface that cause instead of an
        // earlier search-stage error that has already been superseded by the fallbacks.
        last_error = resolve_error;
    }

    tx.send(AsyncEvent::LyricsAutoLoaded {
        request_id: req_id,
        query: q.query,
        candidates,
        doc,
        error: last_error,
    });
}

impl AppState {
    pub(crate) fn with_storage(storage: AppStorage) -> anyhow::Result<Self> {
        Self::new_with_storage(storage, true, None)
    }

    #[cfg(test)]
    pub fn new_for_test() -> Self {
        static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let id = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("blm-rs-test-{}-{id}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let storage = AppStorage::for_dir(dir.clone());
        Self::new_with_storage(storage, false, Some(dir)).expect("init test AppState")
    }

    fn new_with_storage(
        storage: AppStorage,
        startup_network: bool,
        test_temp_dir: Option<PathBuf>,
    ) -> anyhow::Result<Self> {
        if startup_network {
            crate::logging::init(storage.data_dir());
            crate::logging::info(format!(
                "blm-rs {} starting (data_dir={})",
                env!("CARGO_PKG_VERSION"),
                storage.data_dir().display()
            ));
        }
        let rt_owner = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .worker_threads(2)
            .build()?;
        let rt = rt_owner.handle().clone();

        let LoadReport {
            data: persisted,
            issues: load_issues,
        } = storage.load_with_report();
        install_i18n(&persisted.settings.language);
        let bili = BiliClient::new(persisted.cookies.clone())?;
        let audio = AudioEngine::new(persisted.settings.volume, persisted.settings.eq.clone());
        let covers = CoverCache::new(bili.clone(), rt.clone(), storage.cover_db_path());
        let (raw_tx, evt_rx) = mpsc::channel();
        let wake = new_wake_slot();
        let evt_tx = EventSender {
            tx: raw_tx,
            wake: Arc::clone(&wake),
        };
        let (save_tx, mut save_rx) =
            tokio::sync::mpsc::unbounded_channel::<([u64; 4], SavePatch)>();
        let pending_save = Arc::new(Mutex::new(([0u64; 4], SaveMask::default())));
        let save_pending = Arc::clone(&pending_save);
        let save_storage = storage.clone();
        let initial_save_seq = storage.fence_floor();
        rt.spawn(async move {
            let mut retry_patch: Option<([u64; 4], SavePatch)> = None;
            let mut retry_delay = Duration::from_millis(500);
            loop {
                let is_retry = retry_patch.is_some();
                let (mut seqs, mut patch) = match retry_patch.take() {
                    Some(pair) => pair,
                    None => match save_rx.recv().await {
                        Some(pair) => pair,
                        None => break,
                    },
                };
                if is_retry {
                    tokio::time::sleep(retry_delay).await;
                } else {
                    // Brief debounce window coalesces rapid slider drags into a single SSD write
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
                while let Ok((newer_seqs, newer)) = save_rx.try_recv() {
                    for (dst, src) in seqs.iter_mut().zip(newer_seqs) {
                        *dst = (*dst).max(src);
                    }
                    patch.merge(newer);
                }
                if patch.is_empty() {
                    retry_delay = Duration::from_millis(500);
                    continue;
                }
                let st = save_storage.clone();
                let pending = Arc::clone(&save_pending);
                let patch_for_save = patch.clone();
                let save_result = match tokio::task::spawn_blocking(move || {
                    st.save_patch_seq(&patch_for_save, seqs)
                })
                .await
                {
                    Ok(result) => result,
                    Err(err) => Err(anyhow::anyhow!("save worker failed: {err}")),
                };
                match save_result {
                    Ok(()) => {
                        retry_delay = Duration::from_millis(500);
                        if let Ok(mut p) = pending.lock() {
                            if p.0[0] <= seqs[0] {
                                p.1.settings = false;
                            }
                            if p.0[1] <= seqs[1] {
                                p.1.library = false;
                            }
                            if p.0[2] <= seqs[2] {
                                p.1.history = false;
                            }
                            if p.0[3] <= seqs[3] {
                                p.1.auth = false;
                            }
                        }
                    }
                    Err(err) => {
                        if let Some(refused) = err.downcast_ref::<SliceSaveRefused>() {
                            // Permanent (startup-load) refusal: retrying the same slice can never
                            // succeed this session, so acknowledge it instead of backing off forever.
                            crate::logging::warn(format!(
                                "Skipping save: {}. Changes to that file will not persist this session.",
                                refused.message
                            ));
                            retry_delay = Duration::from_millis(500);
                            if let Ok(mut p) = pending.lock() {
                                if p.0[0] <= seqs[0] {
                                    p.1.settings = false;
                                }
                                if p.0[1] <= seqs[1] {
                                    p.1.library = false;
                                }
                                if p.0[2] <= seqs[2] {
                                    p.1.history = false;
                                }
                                if p.0[3] <= seqs[3] {
                                    p.1.auth = false;
                                }
                            }
                        } else {
                            crate::logging::error(format!("Failed to save data files: {err:#}"));
                            retry_patch = Some((seqs, patch));
                            retry_delay = (retry_delay * 2).min(Duration::from_secs(30));
                        }
                    }
                }
            }
        });
        let initial_vol = persisted.settings.volume;
        let initial_playlist_selection = persisted
            .playlists
            .first()
            .map(|p| PlaylistSelection::Playlist(p.id.clone()))
            .unwrap_or(PlaylistSelection::Favorites);
        let mut fav_index: HashMap<String, Vec<(u32, u64)>> =
            HashMap::with_capacity(persisted.favorites.len());
        for t in persisted.favorites.iter() {
            fav_index
                .entry(t.bvid.to_ascii_lowercase())
                .or_default()
                .push((t.page.max(1), t.cid));
        }
        let stream_meta = StreamMetaCache::default();
        {
            let init_storage = storage.clone();
            let download_dir =
                init_storage.resolve_downloads_dir(persisted.settings.download_dir.as_deref());
            rt.spawn_blocking(move || {
                init_storage.cleanup_legacy_caches();
                crate::audio::cleanup_stale_download_parts(&download_dir);
            });
        }

        let mut state = Self {
            rt_owner: Some(rt_owner),
            rt,
            bili,
            audio,
            storage,
            covers,
            persisted,
            evt_tx,
            evt_rx,
            wake,
            active_tab: NavTab::Discover,
            playback_request_id: 0,
            active_playback_req: Arc::new(AtomicU64::new(0)),
            queue: Vec::new(),
            current_index: None,
            pending_next_index: None,
            current_track: None,
            current_quality_label: String::new(),
            current_local_path: None,
            pending_removals: Vec::new(),
            loading_track: false,
            last_finished_seq: 0,
            expected_audio_load_seq: 0,
            audio_snap: AudioSnapshot::default(),
            discover_source: DiscoverSource::CenterHot,
            discover_items: Vec::new(),
            music_center_hot: Vec::new(),
            music_center_hot_periods: Vec::new(),
            music_center_hot_period_idx: 0,
            music_center_orig: Vec::new(),
            music_center_orig_periods: Vec::new(),
            music_center_orig_period_idx: 0,
            music_channel_items: Vec::new(),
            music_channel_display_id: 1,
            discover_loading: false,
            discover_request_id: 0,
            stream_meta,
            search_input: String::new(),
            search_query: String::new(),
            search_results: Vec::new(),
            search_page: 1,
            search_has_more: false,
            search_loading: false,
            search_error: None,
            hot_words: Vec::new(),
            hot_words_loading: false,
            hot_words_fetched_at: None,
            update_check: UpdateCheck::Idle,
            cache_clearing: false,
            search_request_id: 0,
            selected_video: None,
            selected_video_tracks: Vec::new(),
            video_loading: false,
            video_error: None,
            video_retry_input: None,
            video_request_id: 0,
            user: None,
            bili_fav_folders: Vec::new(),
            bili_own_fav_folders: Vec::new(),
            selected_fav_folder_id: None,
            bili_fav_tracks: Vec::new(),
            bili_fav_folders_loading: false,
            bili_fav_tracks_loading: false,
            bili_fav_has_more: false,
            bili_fav_page: 1,
            fav_tracks_request_id: 0,
            own_fav_folders_request_id: 0,
            public_fav_folders_request_id: 0,
            viewing_own_fav_folders: true,
            public_fav_mid: None,
            fav_import_input: String::new(),
            fav_importing: false,
            fav_import_request_id: 0,
            fav_syncing: false,
            fav_syncing_playlist: None,
            playlist_selection: initial_playlist_selection,
            new_playlist_name: String::new(),
            add_to_playlist_target: None,
            auth_epoch: 0,
            qr_modal_open: false,
            qr_poll_active: false,
            qr_request_id: 0,
            qr_session: None,
            qr_status_text: String::new(),
            qr_last_poll: Instant::now(),
            qr_poll_inflight: false,
            cookie_login_input: String::new(),
            cookie_login_busy: false,
            cookie_login_status: String::new(),
            nav_check_pending: false,
            login_retry_at: None,
            login_retry_attempts: 0,
            pending_toasts: Vec::new(),
            muted: initial_vol <= 0.001,
            pre_mute_volume: if initial_vol > 0.001 {
                initial_vol
            } else {
                0.5
            },
            downloading_keys: HashMap::new(),
            download_cancels: HashMap::new(),
            download_tokens: HashMap::new(),
            next_download_token: 0,
            fav_index,
            lyric_request_id: 0,
            lyric_status: LyricStatus::Idle,
            lyric_previous_status: None,
            lyric_query_input: String::new(),
            lyric_candidates: Vec::new(),
            lyric_searching: false,
            lyric_full_view: false,
            lyric_manual_open: false,
            lyric_dismissed: false,
            lyric_offsets: HashMap::new(),
            current_lyric_offset_cached: 0.0,
            system_fonts: Vec::new(),
            system_fonts_requested: false,
            lyric_cache: HashMap::new(),
            lyric_cache_order: VecDeque::new(),
            history_dirty: false,
            history_last_flush: Instant::now(),
            save_seq: initial_save_seq,
            pending_save,
            save_tx,
            _test_temp_dir: TempDirGuard(test_temp_dir),
        };

        for issue in load_issues {
            let msg = match issue.kind {
                LoadIssueKind::Corrupt {
                    backup_path: Some(backup),
                } => {
                    let full_path = backup.display().to_string();
                    let short_name = backup
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| full_path.clone());
                    crate::logging::warn(format!(
                        "Corrupt data file '{}' backed up to '{}'",
                        issue.file_name, full_path
                    ));
                    t!(
                        "toast-corrupt-backup",
                        file = issue.file_name.as_str(),
                        backup = short_name.as_str()
                    )
                    .to_string()
                }
                LoadIssueKind::Corrupt { backup_path: None } => {
                    crate::logging::warn(format!(
                        "Corrupt data file '{}' could not be backed up",
                        issue.file_name
                    ));
                    t!("toast-corrupt-unbacked", file = issue.file_name.as_str()).to_string()
                }
                #[cfg(windows)]
                LoadIssueKind::AuthDecryptFailed => {
                    crate::logging::warn(format!(
                        "Could not decrypt '{}' for current Windows user/machine; file preserved",
                        issue.file_name
                    ));
                    t!("toast-auth-decrypt-failed", file = issue.file_name.as_str()).to_string()
                }
                #[cfg(any(target_os = "linux", target_os = "macos"))]
                LoadIssueKind::AuthKeyringUnavailable => {
                    crate::logging::warn(format!(
                        "OS keyring unavailable; '{}' remains as a private fallback file",
                        issue.file_name
                    ));
                    t!("toast-auth-keyring-unavailable").to_string()
                }
                #[cfg(any(target_os = "linux", target_os = "macos"))]
                LoadIssueKind::AuthKeyringCorrupt => {
                    crate::logging::warn("Saved credentials in OS keyring could not be decoded");
                    t!("toast-auth-keyring-corrupt").to_string()
                }
            };
            state.set_toast(msg);
        }

        if startup_network {
            state.refresh_discover();
            state.check_login_status();
        }
        Ok(state)
    }

    pub fn ensure_system_fonts_loaded(&mut self) {
        if self.system_fonts_requested {
            return;
        }
        self.system_fonts_requested = true;
        let tx = self.evt_tx.clone();
        self.rt.spawn_blocking(move || {
            let fonts = crate::platform::list_system_fonts();
            tx.send(AsyncEvent::SystemFontsLoaded(fonts));
        });
    }

    pub fn set_toast(&mut self, msg: impl Into<String>) {
        self.pending_toasts.push(msg.into());
    }

    pub fn drain_toasts(&mut self) -> Vec<String> {
        std::mem::take(&mut self.pending_toasts)
    }

    pub fn set_wake_callback(&self, cb: WakeCallback) {
        crate::wake::set_wake_callback(&self.wake, Arc::clone(&cb));
        self.audio.set_wake_callback(Arc::clone(&cb));
        self.covers.set_wake_callback(cb);
    }

    pub fn trigger_wake(&self) {
        notify_wake(&self.wake);
    }

    pub fn clamped_text_scale(&self) -> f32 {
        self.persisted.settings.text_scale.clamp(0.75, 1.60)
    }

    pub fn ui_scale(&self) -> f32 {
        self.clamped_text_scale().max(1.0)
    }

    pub fn clear_cache_async(&mut self) {
        if self.cache_clearing {
            return;
        }
        self.cache_clearing = true;
        self.covers.clear_memory();
        self.stream_meta.clear();
        self.lyric_cache.clear();
        self.lyric_cache_order.clear();
        let storage = self.storage.clone();
        let covers = self.covers.clone();
        let tx = self.evt_tx.clone();
        self.rt.spawn_blocking(move || {
            storage.cleanup_legacy_caches();
            covers.clear_disk_blocking();
            tx.send(AsyncEvent::CacheCleared);
        });
    }

    pub fn open_data_dir(&self) {
        let dir = self.storage.data_dir().to_path_buf();
        self.rt.spawn_blocking(move || {
            crate::platform::open_in_file_manager(&dir);
        });
    }

    pub fn open_external_url(&self, url: impl Into<String>) {
        let url = url.into();
        self.rt.spawn_blocking(move || {
            crate::platform::open_url(&url);
        });
    }

    fn enqueue_save(&mut self, mask: SaveMask, patch: SavePatch) {
        self.save_seq = self.save_seq.wrapping_add(1).max(1);
        let seq = self.save_seq;
        let seqs = [
            if mask.settings { seq } else { 0 },
            if mask.library { seq } else { 0 },
            if mask.history { seq } else { 0 },
            if mask.auth { seq } else { 0 },
        ];
        if let Ok(mut pending) = self.pending_save.lock() {
            for (slot, &s) in pending.0.iter_mut().zip(&seqs) {
                *slot = (*slot).max(s);
            }
            pending.1.merge(mask);
        }
        let _ = self.save_tx.send((seqs, patch));
    }

    pub fn save_persisted(&mut self) {
        let patch = SavePatch::settings(self.persisted.settings.clone());
        self.enqueue_save(SaveMask::settings(), patch);
    }

    pub fn save_library(&mut self) {
        let patch = SavePatch::library(
            Arc::clone(&self.persisted.favorites),
            Arc::clone(&self.persisted.playlists),
            Arc::clone(&self.persisted.downloads),
        );
        self.enqueue_save(SaveMask::library(), patch);
    }

    pub fn save_auth(&mut self) {
        let patch = SavePatch::auth(self.persisted.cookies.clone());
        self.enqueue_save(SaveMask::auth(), patch);
    }

    pub fn flush_history_now(&mut self) {
        self.history_dirty = false;
        self.history_last_flush = Instant::now();
        let patch = SavePatch::history(Arc::clone(&self.persisted.history));
        self.enqueue_save(SaveMask::history(), patch);
    }

    pub fn save_persisted_sync(&mut self) {
        self.save_seq = self.save_seq.wrapping_add(1).max(1);
        let seq = self.save_seq;
        let mut mask = self
            .pending_save
            .lock()
            .map(|mut p| {
                for slot in &mut p.0 {
                    *slot = (*slot).max(seq);
                }
                std::mem::take(&mut p.1)
            })
            .unwrap_or_default();
        let history_included = self.history_dirty;
        let previous_history_flush = self.history_last_flush;
        if self.history_dirty {
            self.history_dirty = false;
            self.history_last_flush = Instant::now();
            mask.merge(SaveMask::history());
        }
        if mask.is_empty() {
            return;
        }
        // Persist off the CPUI thread so quitting never stalls on a slow disk, but wait a bounded
        // time for the write so a normal exit still flushes. If it overruns, the process exits and
        // the OS reclaims the worker rather than freezing the UI.
        let storage = self.storage.clone();
        let data = self.persisted.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let spawn = std::thread::Builder::new()
            .name("blm-final-save".to_string())
            .spawn(move || {
                let _ = tx.send(storage.save_masked_seq(&data, mask, seq));
            });
        let outcome = match spawn {
            Ok(_worker) => match rx.recv_timeout(Duration::from_secs(2)) {
                Ok(result) => Some(result),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    crate::logging::warn(
                        "Final save timed out after 2s; exiting without full persistence",
                    );
                    None
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    crate::logging::error("Final save worker exited without reporting a result");
                    Some(Err(anyhow::anyhow!("final save worker panicked")))
                }
            },
            Err(err) => {
                // Thread spawn failed (resource exhaustion): fall back to an inline write.
                crate::logging::warn(format!(
                    "Could not spawn final save worker ({err}); saving inline"
                ));
                Some(self.storage.save_masked_seq(&self.persisted, mask, seq))
            }
        };
        if let Some(Err(err)) = outcome {
            Self::log_final_save_error(&err);
            if err.downcast_ref::<SliceSaveRefused>().is_none() {
                // Transient failure: re-arm the mask (and history dirty flag) so the next call,
                // typically the final one from `Drop`, retries the failed slices.
                if let Ok(mut pending) = self.pending_save.lock() {
                    pending.1.merge(mask);
                }
                if history_included {
                    self.history_dirty = true;
                    self.history_last_flush = previous_history_flush;
                }
            }
        }
    }

    fn log_final_save_error(err: &anyhow::Error) {
        if let Some(refused) = err.downcast_ref::<SliceSaveRefused>() {
            crate::logging::warn(format!("Skipping final save: {}", refused.message));
        } else {
            crate::logging::error(format!("Failed to save data files on exit: {err:#}"));
        }
    }

    pub fn active_discover_periods(&self) -> (&[ChartPeriod], usize) {
        match self.discover_source {
            DiscoverSource::CenterHot => (
                &self.music_center_hot_periods,
                self.music_center_hot_period_idx,
            ),
            DiscoverSource::CenterOriginal => (
                &self.music_center_orig_periods,
                self.music_center_orig_period_idx,
            ),
            DiscoverSource::MusicChannel | DiscoverSource::ZoneRanking => (&[], 0),
        }
    }

    pub fn active_discover_items(&self) -> (&[SearchItem], Option<ChartPeriod>) {
        match self.discover_source {
            DiscoverSource::CenterHot => (
                &self.music_center_hot,
                self.music_center_hot_periods
                    .get(self.music_center_hot_period_idx)
                    .copied(),
            ),
            DiscoverSource::CenterOriginal => (
                &self.music_center_orig,
                self.music_center_orig_periods
                    .get(self.music_center_orig_period_idx)
                    .copied(),
            ),
            DiscoverSource::MusicChannel => (&self.music_channel_items, None),
            DiscoverSource::ZoneRanking => (&self.discover_items, None),
        }
    }

    pub fn can_step_discover_period(&self) -> (bool, bool) {
        let (periods, idx) = self.active_discover_periods();
        (idx + 1 < periods.len(), idx > 0)
    }

    fn spawn_discover_task<F>(
        &self,
        request_id: u64,
        source: DiscoverSource,
        period_idx: usize,
        fut: F,
    ) where
        F: std::future::Future<
                Output = Result<(Option<Vec<ChartPeriod>>, Vec<SearchItem>), anyhow::Error>,
            > + Send
            + 'static,
    {
        let tx = self.evt_tx.clone();
        self.rt.spawn(async move {
            let res = fut.await.map_err(|e| e.to_string());
            tx.send(AsyncEvent::DiscoverLoaded {
                request_id,
                source,
                period_idx,
                result: res,
            });
        });
    }

    pub fn select_discover_period_index(&mut self, idx: usize) {
        let source = self.discover_source;
        // Keep the previous period index/items visible until the new period loads successfully,
        // so a failed request cannot leave old items labelled with the new period.
        let (target_idx, list_id) = match source {
            DiscoverSource::CenterHot => {
                let len = self.music_center_hot_periods.len();
                if len == 0 {
                    return;
                }
                let target = idx.min(len - 1);
                (target, self.music_center_hot_periods[target].list_id)
            }
            DiscoverSource::CenterOriginal => {
                let len = self.music_center_orig_periods.len();
                if len == 0 {
                    return;
                }
                let target = idx.min(len - 1);
                (target, self.music_center_orig_periods[target].list_id)
            }
            DiscoverSource::MusicChannel | DiscoverSource::ZoneRanking => return,
        };
        self.discover_request_id = self.discover_request_id.wrapping_add(1);
        let req_id = self.discover_request_id;
        self.discover_loading = true;
        let bili = self.bili.clone();
        self.spawn_discover_task(req_id, source, target_idx, async move {
            let items = bili.fetch_music_center_list(list_id).await?;
            Ok((None, items))
        });
    }

    /// `delta > 0` moves to an older weekly issue; `delta < 0` moves to a newer issue.
    pub fn step_discover_period(&mut self, delta: isize) {
        let (periods, idx) = self.active_discover_periods();
        if periods.is_empty() {
            return;
        }
        let target = idx as isize + delta;
        if target >= 0 && (target as usize) < periods.len() {
            self.select_discover_period_index(target as usize);
        }
    }

    pub fn select_discover_source(&mut self, source: DiscoverSource) {
        self.discover_source = source;
        self.discover_loading = false;
        self.discover_request_id = self.discover_request_id.wrapping_add(1);
        if self.active_discover_items().0.is_empty() {
            self.refresh_discover();
        }
    }

    pub fn refresh_discover(&mut self) {
        if self.discover_loading {
            return;
        }
        self.discover_request_id = self.discover_request_id.wrapping_add(1);
        let req_id = self.discover_request_id;
        self.discover_loading = true;
        let source = self.discover_source;
        let bili = self.bili.clone();
        match source {
            DiscoverSource::CenterHot | DiscoverSource::CenterOriginal => {
                let list_type = if source == DiscoverSource::CenterHot {
                    1
                } else {
                    2
                };
                self.spawn_discover_task(req_id, source, 0, async move {
                    let (periods, items) = bili.fetch_music_center_chart(list_type).await?;
                    Ok((Some(periods), items))
                });
            }
            DiscoverSource::MusicChannel => {
                let display_id = self.music_channel_display_id;
                self.music_channel_display_id =
                    self.music_channel_display_id.wrapping_add(1).max(1);
                self.spawn_discover_task(req_id, source, 0, async move {
                    let items = bili.fetch_music_channel_feed(display_id).await?;
                    Ok((None, items))
                });
            }
            DiscoverSource::ZoneRanking => {
                self.spawn_discover_task(req_id, source, 0, async move {
                    let items = bili.fetch_music_ranking().await?;
                    Ok((None, items))
                });
            }
        }
    }

    pub fn check_login_status(&mut self) {
        self.nav_check_pending = true;
        self.login_retry_at = None;
        let epoch = self.auth_epoch;
        let bili = self.bili.clone();
        let tx = self.evt_tx.clone();
        self.rt.spawn(async move {
            let res = match bili.fetch_nav_and_refresh_wbi().await {
                Ok(user) => Ok((user, bili.export_cookies_sync())),
                Err(e) => Err(e.to_string()),
            };
            tx.send(AsyncEvent::NavUserChecked {
                auth_epoch: epoch,
                result: res,
            });
        });
    }

    pub fn submit_search(&mut self) {
        // A new explicit search supersedes any in-flight one; `run_search` bumps the request id so
        // the old response is discarded instead of the click being silently dropped.
        let query = self.search_input.trim().to_string();
        if query.is_empty() {
            self.set_toast(t!("toast-search-empty").to_string());
            return;
        }
        if let Some(video_input) = parse_video_input(&query) {
            self.active_tab = NavTab::VideoDetail;
            self.load_video_detail(video_input, None);
            return;
        }
        self.active_tab = NavTab::Search;
        self.search_query = query.clone();
        self.search_page = 1;
        self.search_has_more = false;
        self.search_results.clear();
        self.record_search_history(&query);
        self.run_search(query, 1);
    }

    /// Records a submitted query at the front of the local search history (deduped, capped).
    fn record_search_history(&mut self, query: &str) {
        let query = query.trim();
        if query.is_empty() {
            return;
        }
        let history = &mut self.persisted.settings.search_history;
        history.retain(|h| !h.eq_ignore_ascii_case(query));
        history.insert(0, query.to_string());
        if history.len() > 12 {
            history.truncate(12);
        }
        self.save_persisted();
    }

    /// Fetches Bilibili's live trending search keywords once per session (10-minute TTL), falling
    /// back silently to the curated defaults if unavailable.
    pub fn ensure_hot_words(&mut self) {
        if self.hot_words_loading {
            return;
        }
        if !self.hot_words.is_empty()
            && self
                .hot_words_fetched_at
                .is_some_and(|at| at.elapsed() < Duration::from_secs(600))
        {
            return;
        }
        self.hot_words_loading = true;
        let bili = self.bili.clone();
        let tx = self.evt_tx.clone();
        self.rt.spawn(async move {
            let res = bili
                .fetch_hot_search_words(8)
                .await
                .map_err(|e| e.to_string());
            tx.send(AsyncEvent::HotWordsLoaded(res));
        });
    }

    /// Kicks off an explicit, on-demand update check (no background polling).
    pub fn check_for_updates(&mut self) {
        if matches!(self.update_check, UpdateCheck::Checking) {
            return;
        }
        self.update_check = UpdateCheck::Checking;
        let tx = self.evt_tx.clone();
        self.rt.spawn(async move {
            let res = crate::update::fetch_latest_release(env!("CARGO_PKG_VERSION"))
                .await
                .map_err(|e| e.to_string());
            tx.send(AsyncEvent::UpdateChecked(res));
        });
    }

    pub fn run_search(&mut self, query: String, page: u32) {
        self.search_request_id = self.search_request_id.wrapping_add(1);
        let req_id = self.search_request_id;
        self.search_error = None;
        self.search_loading = true;
        let bili = self.bili.clone();
        let tx = self.evt_tx.clone();
        self.rt.spawn(async move {
            let res = bili
                .search_videos_page(&query, page)
                .await
                .map_err(|e| e.to_string());
            tx.send(AsyncEvent::SearchLoaded {
                request_id: req_id,
                query,
                page,
                result: res,
            });
        });
    }

    pub fn load_video_detail(&mut self, input: VideoInput, auto_play_index: Option<usize>) {
        self.video_request_id = self.video_request_id.wrapping_add(1);
        let req_id = self.video_request_id;
        self.video_loading = true;
        self.video_error = None;
        self.video_retry_input = Some(input.clone());
        // Never leave the previously opened video visible if loading the new one fails.
        self.selected_video = None;
        self.selected_video_tracks.clear();
        let bili = self.bili.clone();
        let tx = self.evt_tx.clone();
        self.rt.spawn(async move {
            let res = bili
                .fetch_video_detail(&input)
                .await
                .map_err(|e| e.to_string());
            tx.send(AsyncEvent::VideoDetailLoaded {
                request_id: req_id,
                auto_play_index,
                result: res,
            });
        });
    }

    pub fn open_bvid_detail(&mut self, bvid: &str) {
        self.active_tab = NavTab::VideoDetail;
        self.load_video_detail(VideoInput::Bvid(bvid.to_string()), None);
    }

    pub fn play_queue(&mut self, tracks: Vec<Track>, start_index: usize) {
        if tracks.is_empty() {
            return;
        }
        let idx = start_index.min(tracks.len() - 1);
        self.queue = tracks;
        self.current_index = Some(idx);
        let track = self.queue[idx].clone();
        self.start_loading_track(track);
    }

    pub fn apply_eq(&mut self) {
        self.audio.set_eq(self.persisted.settings.eq.clone());
        self.save_persisted();
    }

    pub fn export_playlists_to(&mut self, path: &std::path::Path) {
        let playlists = self.persisted.playlists.clone();
        let count = playlists.len();
        let path_owned = path.to_path_buf();
        let path_str = path.display().to_string();
        let tx = self.evt_tx.clone();
        self.rt.spawn_blocking(move || {
            let res = AppStorage::export_playlists_to_file(&path_owned, &playlists)
                .map_err(|e| e.to_string());
            tx.send(AsyncEvent::PlaylistsExported {
                count,
                path: path_str,
                result: res,
            });
        });
    }

    fn generate_unique_playlist_id(&self, prefix: &str) -> String {
        let ts = now_unix_secs();
        let mut id = format!("{prefix}_{ts}");
        let mut seq = 1u32;
        while self.persisted.playlists.iter().any(|p| p.id == id) {
            id = format!("{prefix}_{ts}_{seq}");
            seq += 1;
        }
        id
    }

    pub fn import_playlists_from(&mut self, path: &std::path::Path) {
        let path_owned = path.to_path_buf();
        let tx = self.evt_tx.clone();
        self.rt.spawn_blocking(move || {
            let res =
                AppStorage::import_playlists_from_file(&path_owned).map_err(|e| e.to_string());
            tx.send(AsyncEvent::PlaylistsImported(res));
        });
    }

    pub fn append_to_queue(&mut self, track: Track) {
        if !self.queue.iter().any(|t| t.same_item(&track)) {
            let title = track.title.clone();
            self.queue.push(track);
            self.prewarm_next_track();
            self.set_toast(t!("toast-added-to-queue", title = title.as_str()).to_string());
        } else {
            self.set_toast(t!("toast-already-in-queue").to_string());
        }
    }

    /// Bulk-appends multiple tracks without per-track toasts and returns the number added.
    ///
    /// Runs in `O(Q + M)` time.
    pub fn append_many_to_queue(&mut self, tracks: &[Track]) -> usize {
        let added = append_tracks_dedup(&mut self.queue, tracks);
        if added > 0 {
            self.prewarm_next_track();
        }
        added
    }

    pub fn remove_queue_index(&mut self, idx: usize) {
        if idx < self.queue.len() {
            self.queue.remove(idx);
            if let Some(cur) = self.current_index {
                if idx < cur {
                    self.current_index = Some(cur - 1);
                } else if idx == cur {
                    self.current_index = None;
                    self.pending_next_index = (idx < self.queue.len()).then_some(idx);
                }
            } else if let Some(pending) = self.pending_next_index {
                if idx < pending {
                    self.pending_next_index = Some(pending - 1);
                } else if idx == pending && pending >= self.queue.len() {
                    self.pending_next_index = None;
                }
            }
            self.prewarm_next_track();
        }
    }

    pub fn play_queue_index(&mut self, idx: usize) {
        if let Some(track) = self.queue.get(idx).cloned() {
            self.current_index = Some(idx);
            self.start_loading_track(track);
        }
    }

    pub fn clear_queue(&mut self) {
        self.queue.clear();
        self.current_index = None;
        self.pending_next_index = None;
        // Clearing the queue also stops the current playback: leaving audio running with an
        // empty queue makes the transport controls appear enabled but inert.
        self.playback_request_id = self.playback_request_id.wrapping_add(1);
        self.active_playback_req
            .store(self.playback_request_id, Ordering::Release);
        self.audio.stop();
        self.audio_snap.track_key = None;
        self.audio_snap.is_playing = false;
        self.audio_snap.is_loaded = false;
        self.audio_snap.position_secs = 0.0;
        self.audio_snap.duration_secs = 0.0;
        self.loading_track = false;
        self.current_track = None;
        self.current_quality_label.clear();
        self.current_local_path = None;
        self.flush_pending_removals();
        self.lyric_request_id = self.lyric_request_id.wrapping_add(1);
        self.lyric_status = LyricStatus::Idle;
        self.lyric_previous_status = None;
        self.lyric_candidates.clear();
        self.lyric_searching = false;
        self.current_lyric_offset_cached = 0.0;
        self.set_toast(t!("toast-queue-cleared").to_string());
    }

    pub fn import_public_fav_folder_by_id(&mut self, folder_id: u64) {
        if self.fav_importing {
            return;
        }
        self.fav_import_request_id = self.fav_import_request_id.wrapping_add(1);
        let req_id = self.fav_import_request_id;
        self.fav_importing = true;
        let auth_epoch = self.auth_epoch;
        let link_folder =
            self.user.is_some() && self.bili_own_fav_folders.iter().any(|f| f.id == folder_id);
        let id_str = folder_id.to_string();
        let toast = if link_folder {
            t!("toast-fav-importing-own", id = id_str.as_str())
        } else {
            t!("toast-fav-importing", id = id_str.as_str())
        };
        self.set_toast(toast.to_string());
        let bili = self.bili.clone();
        let tx = self.evt_tx.clone();
        self.rt.spawn(async move {
            let res = bili
                .import_public_fav_folder(folder_id, link_folder)
                .await
                .map_err(|e| e.to_string());
            tx.send(AsyncEvent::PublicFavImported {
                request_id: req_id,
                auth_epoch,
                folder_id,
                link_folder,
                result: res,
            });
        });
    }

    pub fn sync_linked_playlist_from_bili(&mut self, playlist_id: &str) {
        if self.fav_syncing {
            self.set_toast(t!("toast-bili-sync-busy").to_string());
            return;
        }
        let Some(fid) = self
            .persisted
            .playlists
            .iter()
            .find(|p| p.id == playlist_id)
            .and_then(|p| p.linked_fav_id)
        else {
            return;
        };
        self.fav_syncing = true;
        let auth_epoch = self.auth_epoch;
        let pl_id = playlist_id.to_string();
        self.fav_syncing_playlist = Some(pl_id.clone());
        let bili = self.bili.clone();
        let tx = self.evt_tx.clone();
        self.rt.spawn(async move {
            let res = bili
                .import_public_fav_folder(fid, true)
                .await
                .map_err(|e| e.to_string());
            tx.send(AsyncEvent::FavSyncPulled {
                auth_epoch,
                playlist_id: pl_id,
                result: res,
            });
        });
    }

    pub fn unlink_playlist_from_bili(&mut self, playlist_id: &str) {
        if self.fav_syncing {
            self.set_toast(t!("toast-bili-sync-busy").to_string());
            return;
        }
        if let Some(pl) = Arc::make_mut(&mut self.persisted.playlists)
            .iter_mut()
            .find(|p| p.id == playlist_id)
            && pl.linked_fav_id.take().is_some()
        {
            self.save_library();
            self.set_toast(t!("toast-bili-unlinked").to_string());
        }
    }

    pub fn export_playlist_to_bili(
        &mut self,
        playlist_id: &str,
        target: ExportBiliTarget,
        link_after: bool,
    ) {
        if self.user.is_none() {
            self.set_toast(t!("toast-bili-sync-need-login").to_string());
            return;
        }
        if self.fav_syncing {
            self.set_toast(t!("toast-bili-sync-busy").to_string());
            return;
        }
        let Some(pl) = self
            .persisted
            .playlists
            .iter()
            .find(|p| p.id == playlist_id)
        else {
            return;
        };

        // Deduplicate by case-insensitive BVID while preserving playlist order
        let mut seen = HashSet::new();
        let mut videos: Vec<(String, u64)> = Vec::with_capacity(pl.tracks.len());
        for t in &pl.tracks {
            if seen.insert(t.bvid.to_ascii_lowercase()) {
                videos.push((t.bvid.clone(), t.aid));
            }
        }
        let is_new_folder = matches!(target, ExportBiliTarget::NewFolder { .. });
        let auth_epoch = self.auth_epoch;
        let pl_name = pl.name.clone();
        let pl_id = playlist_id.to_string();
        self.fav_syncing = true;
        self.fav_syncing_playlist = Some(pl_id.clone());
        self.set_toast(t!("toast-bili-export-started", name = pl_name.as_str()).to_string());

        let bili = self.bili.clone();
        let tx = self.evt_tx.clone();
        self.rt.spawn(async move {
            let res: Result<(FavFolder, usize, usize), String> = async {
                let folder = match target {
                    ExportBiliTarget::NewFolder { title, private } => bili
                        .create_bili_fav_folder(&title, private)
                        .await
                        .map_err(|e| e.to_string())?,
                    ExportBiliTarget::ExistingFolder {
                        folder_id,
                        folder_title,
                    } => FavFolder {
                        id: folder_id,
                        title: folder_title,
                        media_count: 0,
                        cover_url: None,
                    },
                };

                let mut synced = 0usize;
                let mut failed = 0usize;
                for (i, (bvid, existing_aid)) in videos.iter().enumerate() {
                    if i > 0 {
                        tokio::time::sleep(Duration::from_millis(120)).await;
                    }
                    match bili.resolve_track_aid(bvid, *existing_aid).await {
                        Ok(aid) => match bili.deal_bili_fav_resource(aid, folder.id, true).await {
                            Ok(()) => synced += 1,
                            Err(e) => {
                                let msg = e.to_string();
                                // Stop immediately on session/CSRF/WAF errors instead of spamming
                                // remaining items.
                                if msg.contains("(-101)")
                                    || msg.contains("（-101）")
                                    || msg.contains("(-111)")
                                    || msg.contains("（-111）")
                                    || msg.contains("(-403)")
                                    || msg.contains("（-403）")
                                    || msg.contains("(-412)")
                                    || msg.contains("（-412）")
                                {
                                    return Err(msg);
                                }
                                failed += 1;
                            }
                        },
                        Err(_) => failed += 1,
                    }
                }
                Ok((folder, synced, failed))
            }
            .await;

            tx.send(AsyncEvent::PlaylistExportedToBili {
                auth_epoch,
                playlist_id: pl_id,
                is_new_folder,
                link_after,
                result: res,
            });
        });
    }

    pub fn load_public_user_fav_folders(&mut self, mid: u64) {
        self.viewing_own_fav_folders = false;
        self.public_fav_mid = Some(mid);
        self.own_fav_folders_request_id = self.own_fav_folders_request_id.wrapping_add(1);
        self.fav_tracks_request_id = self.fav_tracks_request_id.wrapping_add(1);
        self.bili_fav_folders_loading = true;
        self.bili_fav_tracks_loading = false;
        self.selected_fav_folder_id = None;
        self.bili_fav_folders.clear();
        self.bili_fav_tracks.clear();
        let mid_str = mid.to_string();
        self.set_toast(t!("toast-fav-loading-uid", mid = mid_str.as_str()).to_string());
        self.request_fav_folders(mid, false, false);
    }

    pub fn submit_public_fav_import(&mut self) -> Result<(), String> {
        if self.fav_importing {
            return Err(t!("dialog-import-fav-busy").to_string());
        }
        let raw = self.fav_import_input.trim().to_string();
        if raw.is_empty() {
            return Err(t!("dialog-import-fav-empty-err").to_string());
        }
        match parse_fav_import_input(&raw) {
            Some(FavImportInput::FolderId(fid)) => {
                self.import_public_fav_folder_by_id(fid);
                Ok(())
            }
            Some(FavImportInput::UserMid(mid)) => {
                self.fav_import_input.clear();
                self.active_tab = NavTab::BiliFavs;
                self.load_public_user_fav_folders(mid);
                Ok(())
            }
            None => Err(t!("toast-fav-invalid-input").to_string()),
        }
    }

    fn start_loading_track(&mut self, track: Track) {
        let mut track = track;
        // A downloaded record carries the resolved cid/duration, so backfill them up front. This
        // both completes the track identity and lets lyrics start immediately (no deferred plan).
        let local_record = self.local_download_for_track(&track);
        if let Some(rec) = &local_record {
            Self::backfill_track_from_download(&mut track, rec);
        }
        self.pending_next_index = None;
        self.playback_request_id = self.playback_request_id.wrapping_add(1);
        let req_id = self.playback_request_id;
        self.active_playback_req.store(req_id, Ordering::Release);
        // Stop any currently playing track immediately instead of overlapping while buffering.
        self.audio.stop();
        // Consume any finished_seq bump from the previous track before this load can fail, so a
        // stale snapshot cannot be mistaken for the new track ending naturally.
        let snap = self.audio.snapshot();
        self.last_finished_seq = snap.finished_seq;
        self.expected_audio_load_seq = snap.load_seq;
        self.audio_snap.track_key = None;
        self.audio_snap.is_playing = false;
        self.audio_snap.is_loaded = false;
        self.audio_snap.position_secs = 0.0;
        self.audio_snap.duration_secs = 0.0;
        self.current_local_path = None;
        self.flush_pending_removals();
        self.loading_track = true;
        self.current_lyric_offset_cached = self
            .lyric_offsets
            .get(&lyric_track_key(&track))
            .copied()
            .unwrap_or(0.0);
        self.current_track = Some(track.clone());
        self.current_quality_label.clear();

        let has_cached_cid = track.cid > 0
            || self
                .stream_meta
                .cached_cid(&track.bvid, track.page)
                .is_some();
        let deferred_lyrics = if has_cached_cid {
            self.start_auto_lyrics(&track);
            None
        } else {
            self.prepare_auto_lyrics_plan(&track)
        };
        let mut deferred_lyrics = deferred_lyrics;

        let bili = self.bili.clone();
        let meta_cache = self.stream_meta.clone();
        let audio = self.audio.clone();
        let rt_handle = self.rt.clone();
        let quality = self.persisted.settings.audio_quality;
        let tx = self.evt_tx.clone();
        let active_req = Arc::clone(&self.active_playback_req);
        let local_path = local_record.as_ref().map(|r| PathBuf::from(&r.file_path));

        self.rt.spawn(async move {
            let is_stale = || active_req.load(Ordering::Acquire) != req_id;

            // Prefer a downloaded local file when present so playback works offline and avoids
            // network streaming entirely. Falls through to streaming if the file is unreadable.
            if let Some(path) = local_path {
                let local_path_for_event = Some(path.clone());
                let audio_local = audio.clone();
                let opened =
                    tokio::task::spawn_blocking(move || audio_local.open_local_decoder(&path))
                        .await;
                if let Ok(Ok(decoder)) = opened {
                    if !is_stale() {
                        tx.send(AsyncEvent::AudioReady {
                            request_id: req_id,
                            track: track.clone(),
                            decoder: Box::new(decoder),
                            quality_label: t!("quality-local").to_string(),
                            local_path: local_path_for_event,
                        });
                        // Local playback skips metadata resolution, so any deferred lyrics plan
                        // must be kicked off here or the lyric panel stays stuck on "searching".
                        if let Some((lyric_req_id, initial)) = deferred_lyrics.take() {
                            tokio::spawn(run_auto_lyrics_task(
                                bili.clone(),
                                tx.clone(),
                                lyric_req_id,
                                track.clone(),
                                initial,
                                None,
                            ));
                        }
                    }
                    return;
                }
            }

            let mut resolved_track = track;
            let fetched_desc =
                match resolve_track_metadata(&bili, &meta_cache, &mut resolved_track).await {
                    Ok(desc) => desc,
                    Err(e) => {
                        if !is_stale() {
                            tx.send(AsyncEvent::AudioFailed {
                                request_id: req_id,
                                error: e.to_string(),
                            });
                        }
                        return;
                    }
                };
            if is_stale() {
                return;
            }

            if let Some((lyric_req_id, initial)) = deferred_lyrics {
                let updated_initial = extract_song_query(&resolved_track, fetched_desc.as_deref());
                let q_start = if fetched_desc.is_some() {
                    updated_initial
                } else {
                    initial
                };
                tokio::spawn(run_auto_lyrics_task(
                    bili.clone(),
                    tx.clone(),
                    lyric_req_id,
                    resolved_track.clone(),
                    q_start,
                    fetched_desc,
                ));
            }

            if resolved_track.cid == 0 {
                tx.send(AsyncEvent::AudioFailed {
                    request_id: req_id,
                    error: t!("err-resolve-audio-part").to_string(),
                });
                return;
            }

            match open_accelerated_stream(
                &bili,
                &meta_cache,
                rt_handle,
                &resolved_track.bvid,
                resolved_track.cid,
                quality,
            )
            .await
            {
                Ok((stream, quality_label)) => {
                    if is_stale() {
                        drop(stream);
                        return;
                    }
                    match tokio::task::spawn_blocking(move || audio.open_decoder(stream)).await {
                        Ok(Ok(decoder)) => {
                            if !is_stale() {
                                tx.send(AsyncEvent::AudioReady {
                                    request_id: req_id,
                                    track: resolved_track,
                                    decoder: Box::new(decoder),
                                    quality_label,
                                    local_path: None,
                                });
                            }
                        }
                        Ok(Err(e)) => {
                            if !is_stale() {
                                tx.send(AsyncEvent::AudioFailed {
                                    request_id: req_id,
                                    error: e.to_string(),
                                });
                            }
                        }
                        Err(e) => {
                            if !is_stale() {
                                tx.send(AsyncEvent::AudioFailed {
                                    request_id: req_id,
                                    error: e.to_string(),
                                });
                            }
                        }
                    }
                }
                Err(e) => {
                    if !is_stale() {
                        tx.send(AsyncEvent::AudioFailed {
                            request_id: req_id,
                            error: e.to_string(),
                        });
                    }
                }
            }
        });
    }

    /// Lightweight metadata-only pre-warm for the next queue track (caches `cid` + signed CDN URL
    /// without downloading audio bytes, cutting next-track switch latency by ~400-700 ms).
    fn prewarm_next_track(&self) {
        if self.queue.len() < 2 {
            return;
        }
        let next_idx = match self.persisted.settings.repeat_mode {
            RepeatMode::ListLoop => match (self.current_index, self.pending_next_index) {
                (Some(cur), _) => (cur + 1) % self.queue.len(),
                (None, Some(next)) if next < self.queue.len() => next,
                _ => return,
            },
            RepeatMode::Sequential => match (self.current_index, self.pending_next_index) {
                (Some(cur), _) if cur + 1 < self.queue.len() => cur + 1,
                (None, Some(next)) if next < self.queue.len() => next,
                _ => return,
            },
            _ => return,
        };
        let Some(mut next) = self.queue.get(next_idx).cloned() else {
            return;
        };
        // A downloaded next track plays from disk, so there is nothing to prewarm over the network.
        if self.local_download_for_track(&next).is_some() {
            return;
        }
        let quality = self.persisted.settings.audio_quality;
        if next.cid == 0
            && let Some((cid, _, _)) = self.stream_meta.cached_cid(&next.bvid, next.page)
        {
            next.cid = cid;
        }
        if next.cid > 0
            && self
                .stream_meta
                .cached_stream(&next.bvid, next.cid, quality)
                .is_some()
        {
            return;
        }
        let bili = self.bili.clone();
        let meta_cache = self.stream_meta.clone();
        self.rt.spawn(async move {
            let _ = resolve_track_metadata(&bili, &meta_cache, &mut next).await;
            if next.cid > 0 {
                let _ = meta_cache
                    .stream_or_fetch(&bili, &next.bvid, next.cid, quality)
                    .await;
            }
        });
    }

    pub fn downloads_dir(&self) -> PathBuf {
        self.storage
            .resolve_downloads_dir(self.persisted.settings.download_dir.as_deref())
    }

    pub fn open_downloads_dir(&self) {
        let dir = self.downloads_dir();
        self.rt.spawn_blocking(move || {
            let _ = std::fs::create_dir_all(&dir);
            crate::platform::open_in_file_manager(&dir);
        });
    }

    pub fn is_downloading(&self, bvid: &str, page: u32) -> bool {
        if self.downloading_keys.is_empty() {
            return false;
        }
        let page = page.max(1);
        let mut buf = [0u8; 32];
        let pages = if let Some(lower) = ascii_lower_stack(bvid, &mut buf) {
            self.downloading_keys.get(lower)
        } else {
            self.downloading_keys.get(&bvid.to_ascii_lowercase())
        };
        pages.is_some_and(|map| map.contains_key(&page))
    }

    /// Fills missing track metadata from a matching download record (which already holds the
    /// resolved cid/duration). Existing non-empty fields are preserved.
    fn backfill_track_from_download(track: &mut Track, rec: &DownloadRecord) {
        if track.cid == 0 && rec.cid > 0 {
            track.cid = rec.cid;
        }
        if track.aid == 0 && rec.aid > 0 {
            track.aid = rec.aid;
        }
        if track.duration_secs == 0 && rec.duration_secs > 0 {
            track.duration_secs = rec.duration_secs;
        }
        if track.cover_url.is_empty() {
            track.cover_url = rec.cover_url.clone();
        }
        if track.part_title.is_none() {
            track.part_title = rec.part_title.clone();
        }
    }

    /// Returns the downloaded record matching `track`, if any.
    fn local_download_for_track(&self, track: &Track) -> Option<DownloadRecord> {
        self.persisted
            .downloads
            .iter()
            .find(|r| r.matches_track(track))
            .cloned()
    }

    /// Plays the given downloaded records as a queue starting at `start_index`.
    pub fn play_downloads(&mut self, records: &[DownloadRecord], start_index: usize) {
        let tracks: Vec<Track> = records.iter().map(DownloadRecord::to_track).collect();
        self.play_queue(tracks, start_index);
    }

    /// Removes one file, retrying briefly so handles released just after Stop (notably on Windows)
    /// are gone before giving up. Returns `true` when the file is no longer present.
    fn remove_file_with_retry(path: &std::path::Path) -> bool {
        for attempt in 0..REMOVE_ATTEMPTS {
            match fs::remove_file(path) {
                Ok(()) => return true,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return true,
                Err(_) if attempt + 1 < REMOVE_ATTEMPTS => thread::sleep(REMOVE_RETRY_DELAY),
                Err(_) => return false,
            }
        }
        false
    }

    /// Removes files on the blocking pool with a short retry window; files that remain locked are
    /// reported back via [`AsyncEvent::RemovalRetry`] so they are not silently orphaned.
    fn spawn_remove_files(rt: &tokio::runtime::Handle, tx: EventSender, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        rt.spawn_blocking(move || {
            let failed: Vec<PathBuf> = paths
                .into_iter()
                .filter(|path| !Self::remove_file_with_retry(path))
                .collect();
            if !failed.is_empty() {
                tx.send(AsyncEvent::RemovalRetry(failed));
            }
        });
    }

    /// Retries deferred removals once playback has been stopped/switched and released the handles.
    fn flush_pending_removals(&mut self) {
        if self.pending_removals.is_empty() {
            return;
        }
        let paths = std::mem::take(&mut self.pending_removals);
        let mut removable = Vec::with_capacity(paths.len());
        let mut still_locked = Vec::new();
        for path in paths {
            if self
                .persisted
                .downloads
                .iter()
                .any(|r| std::path::Path::new(&r.file_path) == path)
            {
                // The path is active again (e.g. re-downloaded); never delete it.
                continue;
            }
            if self.current_local_path.as_deref() == Some(path.as_path()) {
                still_locked.push(path);
            } else {
                removable.push(path);
            }
        }
        self.pending_removals = still_locked;
        if !removable.is_empty() {
            Self::spawn_remove_files(&self.rt, self.evt_tx.clone(), removable);
        }
    }

    /// Deletes a downloaded file (off the UI thread) and, once the OS releases it, removes the
    /// record. Stops playback first when the file is currently playing so Windows unlocks it.
    pub fn delete_download(&mut self, key: &str) {
        let Some(rec) = self
            .persisted
            .downloads
            .iter()
            .find(|r| r.key == key)
            .cloned()
        else {
            return;
        };
        let playing_this_file = self
            .current_local_path
            .as_deref()
            .is_some_and(|p| p == std::path::Path::new(&rec.file_path));
        if playing_this_file {
            self.audio.stop();
            // Consume any natural-end signal that may have raced with stopping, so the next tick
            // does not treat deleting the current file as "track finished" and auto-advance.
            self.last_finished_seq = self.audio.snapshot().finished_seq;
            // Invalidate any in-flight load so a late `AudioReady` cannot resurrect playback of
            // the file we are about to delete (and re-grab its handle on Windows).
            self.playback_request_id = self.playback_request_id.wrapping_add(1);
            self.active_playback_req
                .store(self.playback_request_id, Ordering::Release);
            self.loading_track = false;
            self.current_quality_label.clear();
            self.lyric_request_id = self.lyric_request_id.wrapping_add(1);
            self.lyric_status = LyricStatus::Idle;
            self.lyric_searching = false;
            self.audio_snap.track_key = None;
            self.audio_snap.is_playing = false;
            self.audio_snap.is_loaded = false;
            self.current_local_path = None;
            self.flush_pending_removals();
        }
        let path = PathBuf::from(&rec.file_path);
        let file_path = rec.file_path.clone();
        let file_name = rec.file_name.clone();
        let key = key.to_string();
        let tx = self.evt_tx.clone();
        self.rt.spawn_blocking(move || {
            let mut last_err = None;
            let mut removed = false;
            // Retry briefly: the audio thread may still hold the handle right after Stop.
            for attempt in 0..REMOVE_ATTEMPTS {
                match fs::remove_file(&path) {
                    Ok(()) => {
                        removed = true;
                        break;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        removed = true;
                        break;
                    }
                    Err(e) => {
                        last_err = Some(e.to_string());
                        if attempt + 1 < REMOVE_ATTEMPTS {
                            thread::sleep(REMOVE_RETRY_DELAY);
                        }
                    }
                }
            }
            let result = if removed {
                Ok(())
            } else {
                Err(last_err.unwrap_or_else(|| "unknown error".to_string()))
            };
            tx.send(AsyncEvent::DownloadDeleted {
                key,
                file_path,
                file_name,
                result,
            });
        });
    }

    /// Opens the system file manager with the downloaded file selected in its folder.
    pub fn reveal_download(&self, key: &str) {
        if let Some(rec) = self.persisted.downloads.iter().find(|r| r.key == key) {
            let path = PathBuf::from(&rec.file_path);
            self.rt.spawn_blocking(move || {
                crate::platform::reveal_in_file_manager(&path);
            });
        }
    }

    pub fn download_track(&mut self, track: Track) {
        if self.is_downloading(&track.bvid, track.page) {
            return;
        }
        let key = (track.bvid.to_ascii_lowercase(), track.page.max(1));
        self.downloading_keys
            .entry(key.0.clone())
            .or_default()
            .insert(key.1, Instant::now());
        let cancel = DownloadCancel::new();
        self.download_cancels.insert(key.clone(), cancel.clone());
        self.next_download_token = self.next_download_token.wrapping_add(1).max(1);
        let token = self.next_download_token;
        self.download_tokens.insert(key.clone(), token);

        let clean = self.persisted.settings.clean_titles;
        let display_title = track.display_title(clean).to_string();
        self.set_toast(t!("toast-download-started", title = display_title.as_str()).to_string());

        let bili = self.bili.clone();
        let meta_cache = self.stream_meta.clone();
        let quality = self.persisted.settings.audio_quality;
        let download_dir = self.downloads_dir();
        let tx = self.evt_tx.clone();

        self.rt.spawn(async move {
            let mut resolved = track;
            let resolve_res = tokio::select! {
                biased;
                _ = cancel.cancelled() => Err(t!("err-download-cancelled").to_string()),
                r = resolve_track_metadata(&bili, &meta_cache, &mut resolved) => r
                    .map_err(|e| e.to_string()),
            };
            if let Err(e) = resolve_res {
                tx.send(AsyncEvent::DownloadFinished {
                    key,
                    token,
                    result: Err(e),
                });
                return;
            }

            if cancel.is_cancelled() {
                tx.send(AsyncEvent::DownloadFinished {
                    key,
                    token,
                    result: Err(t!("err-download-cancelled").to_string()),
                });
                return;
            }

            if resolved.cid == 0 {
                tx.send(AsyncEvent::DownloadFinished {
                    key,
                    token,
                    result: Err(t!("err-resolve-audio-part").to_string()),
                });
                return;
            }

            let fetched = tokio::select! {
                biased;
                _ = cancel.cancelled() => {
                    tx.send(AsyncEvent::DownloadFinished {
                        key,
                        token,
                        result: Err(t!("err-download-cancelled").to_string()),
                    });
                    return;
                }
                r = meta_cache.stream_or_fetch(
                    &bili,
                    &resolved.bvid,
                    resolved.cid,
                    quality,
                ) => r,
            };
            let stream_info = match fetched {
                Ok(info) => info,
                Err(e) => {
                    tx.send(AsyncEvent::DownloadFinished {
                        key,
                        token,
                        result: Err(e.to_string()),
                    });
                    return;
                }
            };

            if cancel.is_cancelled() {
                tx.send(AsyncEvent::DownloadFinished {
                    key,
                    token,
                    result: Err(t!("err-download-cancelled").to_string()),
                });
                return;
            }

            let ext = stream_ext_from_mime(&stream_info.mime_type);
            let base_title = resolved.display_title(clean);
            let full_title = match resolved.part_title.as_deref() {
                Some(p) if !p.trim().is_empty() && p.trim() != base_title.trim() => {
                    format!("{base_title} (P{} {p})", resolved.page)
                }
                _ if resolved.page > 1 => format!("{base_title} (P{})", resolved.page),
                _ => base_title.to_string(),
            };
            let filename =
                sanitize_download_filename(&full_title, &resolved.artist, &resolved.bvid, ext);
            let dest_path = download_dir.join(&filename);

            let dl_res =
                match download_audio_to_file(&bili, &stream_info.urls, &dest_path, Some(&cancel))
                    .await
                {
                    Ok((bytes, saved_path)) => Ok((saved_path, stream_info.quality_label, bytes)),
                    Err(first_err) if cancel.is_cancelled() => Err(first_err),
                    Err(first_err) => {
                        meta_cache.invalidate_stream(&resolved.bvid, resolved.cid, quality);
                        let retry = tokio::select! {
                            biased;
                            _ = cancel.cancelled() => None,
                            r = bili.fetch_audio_stream(
                                &resolved.bvid,
                                resolved.cid,
                                quality,
                            ) => r.ok(),
                        };
                        match retry {
                            Some(fresh) => {
                                meta_cache.put_stream(
                                    resolved.bvid.clone(),
                                    resolved.cid,
                                    quality,
                                    fresh.clone(),
                                );
                                download_audio_to_file(
                                    &bili,
                                    &fresh.urls,
                                    &dest_path,
                                    Some(&cancel),
                                )
                                .await
                                .map(|(bytes, p)| (p, fresh.quality_label, bytes))
                            }
                            None => Err(first_err),
                        }
                    }
                };

            match dl_res {
                Ok((saved_path, q_label, size_bytes)) => {
                    let saved_name = saved_path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .map(str::to_string)
                        .unwrap_or(filename);
                    let record = DownloadRecord {
                        key: resolved.unique_key(),
                        bvid: resolved.bvid.clone(),
                        aid: resolved.aid,
                        cid: resolved.cid,
                        page: resolved.page,
                        title: resolved.title.clone(),
                        raw_title: resolved.raw_title.clone(),
                        artist: resolved.artist.clone(),
                        artist_mid: resolved.artist_mid,
                        cover_url: resolved.cover_url.clone(),
                        duration_secs: resolved.duration_secs,
                        part_title: resolved.part_title.clone(),
                        file_name: saved_name,
                        file_path: saved_path.to_string_lossy().into_owned(),
                        quality_label: q_label,
                        size_bytes,
                        downloaded_at: now_unix_secs(),
                    };
                    tx.send(AsyncEvent::DownloadFinished {
                        key,
                        token,
                        result: Ok(record),
                    });
                }
                Err(e) => {
                    tx.send(AsyncEvent::DownloadFinished {
                        key,
                        token,
                        result: Err(e.to_string()),
                    });
                }
            }
        });
    }

    /// Requests cancellation of an in-flight download. The worker reports `DownloadFinished`
    /// shortly after (with an empty/partial `.part` file removed) and clears the indicator.
    pub fn cancel_download(&self, bvid: &str, page: u32) {
        let page = page.max(1);
        let key = (bvid.to_ascii_lowercase(), page);
        if let Some(cancel) = self.download_cancels.get(&key) {
            cancel.cancel();
        }
    }

    #[inline]
    pub fn current_lyric_offset(&self) -> f64 {
        self.current_lyric_offset_cached
    }

    pub fn adjust_lyric_offset(&mut self, delta: f64) {
        if let Some(ref t) = self.current_track {
            let key = lyric_track_key(t);
            let cur = self.lyric_offsets.get(&key).copied().unwrap_or(0.0);
            let next = ((cur + delta).clamp(-30.0, 30.0) * 10.0).round() / 10.0;
            if next.abs() < 0.01 {
                self.lyric_offsets.remove(&key);
                self.current_lyric_offset_cached = 0.0;
            } else {
                if self.lyric_offsets.len() >= 256 && !self.lyric_offsets.contains_key(&key) {
                    // Evict a single entry instead of wiping every per-track offset the user tuned.
                    if let Some(evict) = self.lyric_offsets.keys().next().cloned() {
                        self.lyric_offsets.remove(&evict);
                    }
                }
                self.lyric_offsets.insert(key, next);
                self.current_lyric_offset_cached = next;
            }
            self.trigger_wake();
        }
    }

    pub fn reset_lyric_offset(&mut self) {
        if let Some(ref t) = self.current_track {
            self.lyric_offsets.remove(&lyric_track_key(t));
            self.current_lyric_offset_cached = 0.0;
            self.trigger_wake();
        }
    }

    pub fn dismiss_current_lyrics(&mut self) {
        self.lyric_request_id = self.lyric_request_id.wrapping_add(1);
        self.lyric_dismissed = true;
        self.lyric_status = LyricStatus::Idle;
        self.lyric_previous_status = None;
        self.lyric_manual_open = false;
        self.lyric_searching = false;
    }

    pub fn set_lyrics_enabled(&mut self, enabled: bool) {
        self.persisted.settings.lyrics_enabled = enabled;
        self.save_persisted();
        if !enabled {
            self.dismiss_current_lyrics();
        } else if let Some(track) = self.current_track.clone() {
            self.start_auto_lyrics(&track);
        }
    }

    fn prepare_auto_lyrics_plan(
        &mut self,
        track: &Track,
    ) -> Option<(u64, crate::lyrics::ExtractedSongQuery)> {
        self.lyric_request_id = self.lyric_request_id.wrapping_add(1);
        let req_id = self.lyric_request_id;
        let initial = extract_song_query(track, None);
        self.lyric_query_input = initial.query.clone();
        self.lyric_candidates.clear();
        self.lyric_searching = false;
        self.lyric_previous_status = None;
        self.lyric_manual_open = false;
        self.lyric_dismissed = false;

        if !self.persisted.settings.lyrics_enabled {
            self.lyric_status = LyricStatus::Idle;
            return None;
        }

        // Reuse in-memory RAM lyrics cache (0 network, 0 SSD writes)
        let cache_key = lyric_track_key(track);
        if let Some(cached) = self.lyric_cache.get(&cache_key).cloned() {
            self.lyric_cache_order.retain(|k| k != &cache_key);
            self.lyric_cache_order.push_back(cache_key);
            self.lyric_status = LyricStatus::Loaded(cached);
            return None;
        }

        self.lyric_status = LyricStatus::Loading;
        Some((req_id, initial))
    }

    pub fn start_auto_lyrics(&mut self, track: &Track) {
        let Some((req_id, initial)) = self.prepare_auto_lyrics_plan(track) else {
            return;
        };
        let track_bg = track.clone();
        let bili = self.bili.clone();
        let tx = self.evt_tx.clone();
        self.rt.spawn(run_auto_lyrics_task(
            bili, tx, req_id, track_bg, initial, None,
        ));
    }

    fn prepare_manual_lyrics_search(&mut self) -> Option<(u64, String, u64)> {
        let query = self.lyric_query_input.trim().to_string();
        if query.is_empty() {
            return None;
        }
        // Invalidating the in-flight auto-lyrics request must not leave the lyrics pane stuck on
        // `Loading`: fall back to the status that preceded it until the user picks a candidate.
        if matches!(self.lyric_status, LyricStatus::Loading) {
            self.lyric_status = self
                .lyric_previous_status
                .take()
                .unwrap_or(LyricStatus::NotFound);
        }
        // A new explicit query supersedes any in-flight manual search; the older task's result is
        // discarded by the request-id check when it arrives.
        self.lyric_request_id = self.lyric_request_id.wrapping_add(1);
        let req_id = self.lyric_request_id;
        self.lyric_searching = true;
        let dur = self
            .current_track
            .as_ref()
            .map(|t| t.duration_secs)
            .unwrap_or(0);
        Some((req_id, query, dur))
    }

    pub fn search_lyrics_manual(&mut self) {
        let Some((req_id, query, dur)) = self.prepare_manual_lyrics_search() else {
            return;
        };
        let bili = self.bili.clone();
        let tx = self.evt_tx.clone();
        self.rt.spawn(async move {
            let (candidates, error) =
                search_lyrics_candidates_with_error(bili.plain_http(), &query, &query, "", dur)
                    .await;
            tx.send(AsyncEvent::LyricsSearchLoaded {
                request_id: req_id,
                candidates,
                error,
            });
        });
    }

    pub fn apply_lyric_candidate(&mut self, idx: usize) {
        let Some(cand) = self.lyric_candidates.get(idx).cloned() else {
            return;
        };
        self.lyric_request_id = self.lyric_request_id.wrapping_add(1);
        let req_id = self.lyric_request_id;
        if !matches!(self.lyric_status, LyricStatus::Loading) {
            self.lyric_previous_status = Some(self.lyric_status.clone());
        }
        self.lyric_status = LyricStatus::Loading;
        let bili = self.bili.clone();
        let tx = self.evt_tx.clone();
        self.rt.spawn(async move {
            let res = resolve_candidate_lyrics(bili.plain_http(), &cand)
                .await
                .map_err(|e| e.to_string());
            tx.send(AsyncEvent::LyricsCandidateApplied {
                request_id: req_id,
                result: res,
            });
        });
    }

    pub fn next_track(&mut self) {
        if self.queue.is_empty() {
            return;
        }
        let next_idx = match self.persisted.settings.repeat_mode {
            RepeatMode::Shuffle => {
                if self.current_index.is_none()
                    && let Some(idx) = self
                        .pending_next_index
                        .take()
                        .filter(|&n| n < self.queue.len())
                {
                    idx
                } else if self.queue.len() > 1 {
                    let mut rng = rand::rng();
                    let mut pick = rng.random_range(0..self.queue.len());
                    if let Some(cur) = self.current_index
                        && pick == cur
                    {
                        pick = (pick + 1) % self.queue.len();
                    }
                    pick
                } else {
                    0
                }
            }
            RepeatMode::Sequential => match self.current_index {
                Some(i) if i + 1 < self.queue.len() => i + 1,
                // Sequential playback stops at the end of the queue instead of wrapping.
                Some(_) => return,
                None => match self.pending_next_index.take() {
                    Some(n) if n < self.queue.len() => n,
                    _ => return,
                },
            },
            _ => match self.current_index {
                Some(i) => (i + 1) % self.queue.len(),
                None => self
                    .pending_next_index
                    .take()
                    .filter(|&n| n < self.queue.len())
                    .unwrap_or(0),
            },
        };
        self.play_queue_index(next_idx);
    }

    pub fn prev_track(&mut self) {
        if self.queue.is_empty() {
            return;
        }
        // If more than 4 seconds in, restart current song first
        if self.audio_snap.is_loaded && self.audio_snap.position_secs > 4.0 {
            self.audio.seek(0.0);
            return;
        }
        // In Sequential mode stop at the start of the queue instead of wrapping to the end.
        if matches!(self.persisted.settings.repeat_mode, RepeatMode::Sequential) {
            match self.current_index {
                Some(0) => return,
                Some(i) => self.play_queue_index(i - 1),
                None => {
                    // After removing the playing item, `pending_next_index` marks where it was;
                    // stepping back from there reaches the preceding track.
                    if let Some(n) = self.pending_next_index.take().filter(|&n| n > 0) {
                        self.play_queue_index(n - 1);
                    }
                }
            }
            return;
        }
        let prev_idx = match self.current_index {
            Some(0) => self.queue.len() - 1,
            Some(i) => i - 1,
            None => match self.pending_next_index.take() {
                Some(n) if n > 0 && n <= self.queue.len() => n - 1,
                _ => self.queue.len() - 1,
            },
        };
        self.play_queue_index(prev_idx);
    }

    fn handle_natural_track_end(&mut self) {
        if self.queue.is_empty() {
            if self.persisted.settings.repeat_mode == RepeatMode::SingleLoop
                && let Some(track) = self.current_track.clone()
            {
                self.start_loading_track(track);
            }
            return;
        }
        match self.persisted.settings.repeat_mode {
            RepeatMode::SingleLoop => {
                if let Some(idx) = self.current_index {
                    self.play_queue_index(idx);
                } else if let Some(idx) = self
                    .pending_next_index
                    .take()
                    .filter(|&n| n < self.queue.len())
                {
                    self.play_queue_index(idx);
                } else if let Some(track) = self
                    .current_track
                    .clone()
                    .filter(|track| self.queue.iter().any(|q| q.same_item(track)))
                {
                    self.start_loading_track(track);
                }
            }
            RepeatMode::Sequential => {
                if let Some(idx) = self.current_index
                    && idx + 1 < self.queue.len()
                {
                    self.play_queue_index(idx + 1);
                } else if self.current_index.is_none()
                    && let Some(next_idx) = self.pending_next_index.take()
                    && next_idx < self.queue.len()
                {
                    self.play_queue_index(next_idx);
                }
            }
            RepeatMode::ListLoop | RepeatMode::Shuffle => {
                self.next_track();
            }
        }
    }

    pub fn toggle_play_pause(&mut self) {
        if !self.loading_track && self.audio_snap.is_loaded {
            self.audio.toggle_play_pause();
        } else if !self.loading_track
            && let Some(track) = self.current_track.clone()
        {
            self.start_loading_track(track);
        } else if !self.loading_track && !self.queue.is_empty() {
            self.play_queue_index(0);
        }
    }

    pub fn set_volume(&mut self, vol: f32) {
        let clamped = vol.clamp(0.0, 1.0);
        self.persisted.settings.volume = clamped;
        self.muted = clamped <= 0.001;
        if clamped > 0.001 {
            self.pre_mute_volume = clamped;
        }
        self.audio.set_volume(clamped);
        self.save_persisted();
    }

    pub fn toggle_mute(&mut self) {
        if self.muted {
            let restore = if self.pre_mute_volume > 0.001 {
                self.pre_mute_volume
            } else {
                0.5
            };
            self.set_volume(restore);
        } else {
            let cur = self.persisted.settings.volume;
            self.pre_mute_volume = if cur > 0.001 { cur } else { 0.5 };
            self.set_volume(0.0);
        }
    }

    pub fn cycle_repeat_mode(&mut self) {
        self.persisted.settings.repeat_mode = self.persisted.settings.repeat_mode.next();
        let mode_lbl = repeat_mode_msg(self.persisted.settings.repeat_mode).to_string();
        self.set_toast(t!("toast-repeat-mode", mode = mode_lbl.as_str()).to_string());
        self.save_persisted();
        self.prewarm_next_track();
    }

    #[inline]
    pub fn is_favorite(&self, bvid: &str, page: u32, cid: u64) -> bool {
        if self.fav_index.is_empty() {
            return false;
        }
        let mut buf = [0u8; 32];
        let entries = if let Some(lower) = ascii_lower_stack(bvid, &mut buf) {
            self.fav_index.get(lower)
        } else {
            self.fav_index.get(&bvid.to_ascii_lowercase())
        };
        entries.is_some_and(|list| {
            let page = page.max(1);
            list.iter().any(|&(p, c)| {
                if cid > 0 {
                    c == cid || (c == 0 && p == page)
                } else {
                    p == page
                }
            })
        })
    }

    pub fn toggle_favorite(&mut self, track: Track) {
        let mut removed_any = false;
        let mut removed_bvid_key: Option<String> = None;

        // Match a single favorite with the same track identity (`same_item` handles unresolved
        // `cid == 0` rows by page) instead of wiping every part of a multi-part video.
        if let Some(pos) = self
            .persisted
            .favorites
            .iter()
            .position(|t| t.same_item(&track))
        {
            let removed = Arc::make_mut(&mut self.persisted.favorites).remove(pos);
            let key = removed.bvid.to_ascii_lowercase();
            if let Some(cids) = self.fav_index.get_mut(&key) {
                if let Some(cpos) = cids
                    .iter()
                    .position(|&(p, c)| p == removed.page.max(1) && c == removed.cid)
                {
                    cids.swap_remove(cpos);
                }
                if cids.is_empty() {
                    removed_bvid_key = Some(key);
                }
            }
            removed_any = true;
        }

        if let Some(key) = removed_bvid_key {
            self.fav_index.remove(&key);
        }

        if removed_any {
            self.set_toast(t!("toast-removed-favorite").to_string());
        } else {
            let title = track.title.clone();
            self.fav_index
                .entry(track.bvid.to_ascii_lowercase())
                .or_default()
                .push((track.page.max(1), track.cid));
            Arc::make_mut(&mut self.persisted.favorites).insert(0, track);
            self.set_toast(t!("toast-added-favorite", title = title.as_str()).to_string());
        }
        self.save_library();
    }

    pub fn record_history(&mut self, track: Track) {
        let history = Arc::make_mut(&mut self.persisted.history);
        history.retain(|t| !t.same_item(&track));
        history.insert(0, track);
        if history.len() > 200 {
            history.truncate(200);
        }
        // SSD-friendly lazy flush: batched every 45s and on exit
        self.history_dirty = true;
    }

    pub fn create_playlist(&mut self, name: String) -> bool {
        let trimmed = name.trim().to_string();
        if trimmed.is_empty() {
            return false;
        }
        let id = self.generate_unique_playlist_id("pl");
        let pl = Playlist {
            id: id.clone(),
            name: trimmed.clone(),
            tracks: Vec::new(),
            created_at: now_unix_secs(),
            linked_fav_id: None,
        };
        Arc::make_mut(&mut self.persisted.playlists).push(pl);
        self.playlist_selection = PlaylistSelection::Playlist(id);
        self.new_playlist_name.clear();
        self.set_toast(t!("toast-playlist-created", name = trimmed.as_str()).to_string());
        self.save_library();
        true
    }

    pub fn create_playlist_with_track(&mut self, name: String, track: Track) -> bool {
        let trimmed = name.trim().to_string();
        if trimmed.is_empty() {
            return false;
        }
        let id = self.generate_unique_playlist_id("pl");
        let pl = Playlist {
            id: id.clone(),
            name: trimmed.clone(),
            tracks: vec![track],
            created_at: now_unix_secs(),
            linked_fav_id: None,
        };
        Arc::make_mut(&mut self.persisted.playlists).push(pl);
        self.playlist_selection = PlaylistSelection::Playlist(id);
        self.new_playlist_name.clear();
        self.set_toast(t!("toast-added-to-playlist", name = trimmed.as_str()).to_string());
        self.save_library();
        true
    }

    pub fn rename_playlist(&mut self, id: &str, new_name: String) -> bool {
        let trimmed = new_name.trim().to_string();
        if trimmed.is_empty() {
            return false;
        }
        if let Some(pl) = Arc::make_mut(&mut self.persisted.playlists)
            .iter_mut()
            .find(|p| p.id == id)
        {
            pl.name = trimmed.clone();
            self.set_toast(t!("toast-playlist-renamed", name = trimmed.as_str()).to_string());
            self.save_library();
            true
        } else {
            false
        }
    }

    pub fn delete_playlist(&mut self, id: &str) {
        if self.fav_syncing && self.fav_syncing_playlist.as_deref() == Some(id) {
            self.set_toast(t!("toast-bili-sync-busy").to_string());
            return;
        }
        Arc::make_mut(&mut self.persisted.playlists).retain(|p| p.id != id);
        let selected_this = matches!(
            &self.playlist_selection,
            PlaylistSelection::Playlist(selected) if selected == id
        );
        if selected_this {
            self.playlist_selection = self
                .persisted
                .playlists
                .first()
                .map(|p| PlaylistSelection::Playlist(p.id.clone()))
                .unwrap_or(PlaylistSelection::Favorites);
        }
        self.set_toast(t!("toast-playlist-deleted").to_string());
        self.save_library();
    }

    fn spawn_fav_deal_sync(&mut self, bvid: String, aid: u64, folder_id: u64, add: bool) {
        if self.user.is_none() {
            self.set_toast(t!("toast-bili-sync-need-login").to_string());
            return;
        }
        let bili = self.bili.clone();
        let tx = self.evt_tx.clone();
        let auth_epoch = self.auth_epoch;
        self.rt.spawn(async move {
            let res = async {
                let resolved_aid = bili.resolve_track_aid(&bvid, aid).await?;
                bili.deal_bili_fav_resource(resolved_aid, folder_id, add)
                    .await
            }
            .await
            .map_err(|e| e.to_string());
            tx.send(AsyncEvent::FavDealFinished {
                auth_epoch,
                added: add,
                result: res,
            });
        });
    }

    pub fn add_track_to_playlist(&mut self, playlist_id: &str, track: Track) {
        let mut sync_target: Option<(String, u64, u64)> = None;
        if let Some(pl) = Arc::make_mut(&mut self.persisted.playlists)
            .iter_mut()
            .find(|p| p.id == playlist_id)
        {
            if !pl.tracks.iter().any(|t| t.same_item(&track)) {
                let already_has_bvid = pl.contains_bvid(&track.bvid);
                let bvid = track.bvid.clone();
                let aid = track.aid;
                let linked = pl.linked_fav_id;
                pl.tracks.push(track);
                let name = pl.name.clone();
                self.set_toast(t!("toast-added-to-playlist", name = name.as_str()).to_string());
                self.save_library();
                if let Some(fid) = linked
                    && !already_has_bvid
                {
                    sync_target = Some((bvid, aid, fid));
                }
            } else {
                self.set_toast(t!("toast-already-in-playlist").to_string());
            }
        }
        if let Some((bvid, aid, fid)) = sync_target {
            self.spawn_fav_deal_sync(bvid, aid, fid, true);
        }
    }

    pub fn remove_track_from_playlist(&mut self, playlist_id: &str, idx: usize) {
        let mut sync_target: Option<(String, u64, u64)> = None;
        if let Some(pl) = Arc::make_mut(&mut self.persisted.playlists)
            .iter_mut()
            .find(|p| p.id == playlist_id)
            && idx < pl.tracks.len()
        {
            let removed = pl.tracks.remove(idx);
            // Bilibili favorites are per-video (`aid`), so only remove remotely when no other
            // part remains.
            if let Some(fid) = pl.linked_fav_id
                && !pl.contains_bvid(&removed.bvid)
            {
                sync_target = Some((removed.bvid, removed.aid, fid));
            }
            self.save_library();
            self.set_toast(t!("toast-removed-from-playlist").to_string());
        }
        if let Some((bvid, aid, fid)) = sync_target {
            self.spawn_fav_deal_sync(bvid, aid, fid, false);
        }
    }

    /// Invalidates in-flight auth-scoped account requests and clears their busy indicators.
    /// Callers that start or cancel a cookie login must use this instead of bumping `auth_epoch`
    /// alone, otherwise the completion events are dropped while `fav_syncing` or the folder
    /// loading flags remain set forever.
    fn invalidate_auth_inflight(&mut self) {
        self.auth_epoch = self.auth_epoch.wrapping_add(1);
        self.own_fav_folders_request_id = self.own_fav_folders_request_id.wrapping_add(1);
        self.public_fav_folders_request_id = self.public_fav_folders_request_id.wrapping_add(1);
        self.fav_tracks_request_id = self.fav_tracks_request_id.wrapping_add(1);
        self.fav_import_request_id = self.fav_import_request_id.wrapping_add(1);
        self.fav_syncing = false;
        self.fav_syncing_playlist = None;
        self.fav_importing = false;
        self.bili_fav_folders_loading = false;
        self.bili_fav_tracks_loading = false;
        self.nav_check_pending = false;
        self.login_retry_at = None;
        self.login_retry_attempts = 0;
    }

    pub fn start_qr_login(&mut self) {
        self.qr_modal_open = true;
        self.qr_poll_active = true;
        self.qr_request_id = self.qr_request_id.wrapping_add(1);
        let req_id = self.qr_request_id;
        self.qr_session = None;
        self.qr_poll_inflight = false;
        self.qr_status_text = t!("status-qr-fetching").to_string();
        if self.cookie_login_busy {
            self.cookie_login_busy = false;
            self.invalidate_auth_inflight();
        }
        self.cookie_login_status.clear();
        let bili = self.bili.clone();
        let tx = self.evt_tx.clone();
        self.rt.spawn(async move {
            let res = bili.generate_login_qr().await.map_err(|e| e.to_string());
            tx.send(AsyncEvent::QrGenerated {
                request_id: req_id,
                result: res,
            });
        });
    }

    pub fn close_login_modal(&mut self) {
        let was_active = self.qr_modal_open || self.cookie_login_busy || self.qr_session.is_some();
        if self.cookie_login_busy {
            self.cookie_login_busy = false;
            self.invalidate_auth_inflight();
        }
        if was_active {
            self.qr_request_id = self.qr_request_id.wrapping_add(1);
        }
        self.qr_modal_open = false;
        self.qr_poll_active = false;
        self.qr_poll_inflight = false;
        self.qr_session = None;
        self.cookie_login_input.clear();
        self.cookie_login_status.clear();
    }

    pub fn submit_cookie_login(&mut self) {
        if self.cookie_login_busy {
            return;
        }
        let raw = self.cookie_login_input.trim().to_string();
        if raw.is_empty() {
            self.cookie_login_status = t!("status-cookie-empty").to_string();
            return;
        }
        self.invalidate_auth_inflight();
        let epoch = self.auth_epoch;
        self.cookie_login_busy = true;
        self.cookie_login_status = t!("status-cookie-verifying").to_string();
        let bili = self.bili.clone();
        let tx = self.evt_tx.clone();
        self.rt.spawn(async move {
            let res = bili
                .verify_cookie_input(&raw)
                .await
                .map_err(|e| e.to_string());
            tx.send(AsyncEvent::CookieLoginDone {
                auth_epoch: epoch,
                result: res,
            });
        });
    }

    fn reset_account_scoped_feeds(&mut self) {
        self.stream_meta.clear();
        self.music_channel_items.clear();
        self.music_channel_display_id = 1;
        self.own_fav_folders_request_id = self.own_fav_folders_request_id.wrapping_add(1);
        self.public_fav_folders_request_id = self.public_fav_folders_request_id.wrapping_add(1);
        self.fav_tracks_request_id = self.fav_tracks_request_id.wrapping_add(1);
        self.bili_fav_folders.clear();
        self.bili_own_fav_folders.clear();
        self.bili_fav_tracks.clear();
        self.selected_fav_folder_id = None;
        self.bili_fav_folders_loading = false;
        self.bili_fav_tracks_loading = false;
        self.bili_fav_has_more = false;
        self.bili_fav_page = 1;
        self.viewing_own_fav_folders = true;
        self.public_fav_mid = None;
        if self.discover_source == DiscoverSource::MusicChannel {
            self.discover_loading = false;
            self.refresh_discover();
        }
    }

    fn reconcile_fav_folder_selection(&mut self) {
        let selected_valid = self
            .selected_fav_folder_id
            .is_some_and(|id| self.bili_fav_folders.iter().any(|f| f.id == id));
        if selected_valid {
            return;
        }
        self.selected_fav_folder_id = None;
        self.bili_fav_tracks.clear();
        self.bili_fav_has_more = false;
        self.bili_fav_page = 1;
        self.bili_fav_tracks_loading = false;
        self.fav_tracks_request_id = self.fav_tracks_request_id.wrapping_add(1);
        if let Some(fid) = self.bili_fav_folders.first().map(|f| f.id) {
            self.load_bili_fav_tracks(fid, 1);
        }
    }

    fn insert_lyric_cache(&mut self, doc: &Arc<LyricsDoc>) {
        if let Some(ref t) = self.current_track {
            let key = lyric_track_key(t);
            if self.lyric_cache.contains_key(&key) {
                // Refresh recency so a replayed track stays in the cache instead of being
                // evicted ahead of one-shot entries.
                self.lyric_cache_order.retain(|k| k != &key);
            } else {
                while self.lyric_cache.len() >= 32 {
                    if let Some(oldest) = self.lyric_cache_order.pop_front() {
                        self.lyric_cache.remove(&oldest);
                    } else {
                        self.lyric_cache.clear();
                        break;
                    }
                }
            }
            self.lyric_cache_order.push_back(key.clone());
            self.lyric_cache.insert(key, Arc::clone(doc));
        }
    }

    #[cfg(test)]
    pub fn set_test_user(&mut self, user: BiliUser) {
        self.auth_epoch = self.auth_epoch.wrapping_add(1);
        self.user = Some(user);
    }

    pub fn logout(&mut self) {
        self.auth_epoch = self.auth_epoch.wrapping_add(1);
        self.own_fav_folders_request_id = self.own_fav_folders_request_id.wrapping_add(1);
        self.public_fav_folders_request_id = self.public_fav_folders_request_id.wrapping_add(1);
        self.fav_import_request_id = self.fav_import_request_id.wrapping_add(1);
        self.cookie_login_busy = false;
        self.nav_check_pending = false;
        self.login_retry_at = None;
        self.login_retry_attempts = 0;
        self.fav_syncing = false;
        self.fav_syncing_playlist = None;
        self.fav_importing = false;
        self.bili_fav_folders_loading = false;
        self.bili_fav_tracks_loading = false;
        self.viewing_own_fav_folders = true;
        self.bili.clear_auth_cookies_sync();
        self.persisted.cookies.clear();
        self.user = None;
        self.bili_fav_folders.clear();
        self.bili_own_fav_folders.clear();
        self.bili_fav_tracks.clear();
        self.selected_fav_folder_id = None;
        self.reset_account_scoped_feeds();
        self.save_auth();
        self.set_toast(t!("toast-logged-out").to_string());
    }

    pub fn is_bili_fav_busy(&self) -> bool {
        self.bili_fav_folders_loading || self.bili_fav_tracks_loading
    }

    pub fn is_viewing_own_fav_folders(&self) -> bool {
        self.viewing_own_fav_folders
    }

    pub fn load_bili_fav_folders(&mut self) {
        let Some(ref user) = self.user else {
            return;
        };
        let mid = user.mid;
        self.viewing_own_fav_folders = true;
        self.public_fav_mid = None;
        self.public_fav_folders_request_id = self.public_fav_folders_request_id.wrapping_add(1);
        self.bili_fav_folders = self.bili_own_fav_folders.clone();
        self.reconcile_fav_folder_selection();
        self.bili_fav_folders_loading = true;
        self.request_fav_folders(mid, true, false);
    }

    fn request_fav_folders(&mut self, mid: u64, is_own: bool, silent: bool) {
        let request_id = if is_own {
            self.own_fav_folders_request_id = self.own_fav_folders_request_id.wrapping_add(1);
            self.own_fav_folders_request_id
        } else {
            self.public_fav_folders_request_id = self.public_fav_folders_request_id.wrapping_add(1);
            self.public_fav_folders_request_id
        };
        let auth_epoch = self.auth_epoch;
        let bili = self.bili.clone();
        let tx = self.evt_tx.clone();
        self.rt.spawn(async move {
            let res = bili
                .fetch_user_fav_folders(mid)
                .await
                .map_err(|e| e.to_string());
            tx.send(AsyncEvent::FavFoldersLoaded {
                request_id,
                auth_epoch,
                is_own,
                silent,
                result: res,
            });
        });
    }

    /// Whether a favorites refresh has a signed-in or public user target to fetch.
    pub fn can_refresh_bili_favs(&self) -> bool {
        if self.viewing_own_fav_folders {
            self.user.is_some()
        } else {
            self.public_fav_mid.is_some()
        }
    }

    /// Re-fetches the visible Bilibili favorites folder list and the selected folder's tracks.
    pub fn refresh_bili_favs(&mut self) {
        if self.bili_fav_folders_loading || self.bili_fav_tracks_loading {
            return;
        }
        let (mid, is_own) = if self.viewing_own_fav_folders {
            match self.user {
                Some(ref user) => (user.mid, true),
                None => return,
            }
        } else {
            match self.public_fav_mid {
                Some(mid) => (mid, false),
                None => return,
            }
        };
        self.bili_fav_folders_loading = true;
        self.request_fav_folders(mid, is_own, false);
        if let Some(folder_id) = self.selected_fav_folder_id {
            self.load_bili_fav_tracks(folder_id, 1);
        }
    }

    pub fn refresh_own_fav_folders_silent(&mut self) {
        let Some(mid) = self.user.as_ref().map(|user| user.mid) else {
            return;
        };
        self.request_fav_folders(mid, true, true);
    }

    pub fn load_bili_fav_tracks(&mut self, folder_id: u64, page: u32) {
        let switched = self.selected_fav_folder_id != Some(folder_id);
        if page > 1 && !switched && self.bili_fav_tracks_loading {
            return;
        }
        let page = if switched { 1 } else { page };
        self.fav_tracks_request_id = self.fav_tracks_request_id.wrapping_add(1);
        let req_id = self.fav_tracks_request_id;
        self.selected_fav_folder_id = Some(folder_id);
        if switched {
            self.bili_fav_tracks.clear();
            self.bili_fav_has_more = false;
            self.bili_fav_page = 1;
        }
        self.bili_fav_tracks_loading = true;
        let bili = self.bili.clone();
        let tx = self.evt_tx.clone();
        self.rt.spawn(async move {
            let res = bili
                .fetch_fav_folder_tracks(folder_id, page)
                .await
                .map_err(|e| e.to_string());
            tx.send(AsyncEvent::FavTracksLoaded {
                request_id: req_id,
                folder_id,
                page,
                result: res,
            });
        });
    }

    /// Drains async events, refreshes audio snapshot, handles auto-advance & QR polling.
    pub fn tick(&mut self) {
        while let Ok(evt) = self.evt_rx.try_recv() {
            match evt {
                AsyncEvent::DiscoverLoaded {
                    request_id,
                    source,
                    period_idx,
                    result,
                } => {
                    if request_id == self.discover_request_id {
                        self.discover_loading = false;
                        match result {
                            Ok((periods_opt, items)) => match source {
                                DiscoverSource::CenterHot => {
                                    if let Some(periods) = periods_opt {
                                        self.music_center_hot_periods = periods;
                                    }
                                    self.music_center_hot_period_idx = period_idx;
                                    self.music_center_hot = items;
                                }
                                DiscoverSource::CenterOriginal => {
                                    if let Some(periods) = periods_opt {
                                        self.music_center_orig_periods = periods;
                                    }
                                    self.music_center_orig_period_idx = period_idx;
                                    self.music_center_orig = items;
                                }
                                DiscoverSource::MusicChannel => {
                                    self.music_channel_items = items;
                                }
                                DiscoverSource::ZoneRanking => {
                                    self.discover_items = items;
                                }
                            },
                            Err(err) => self.set_toast(err),
                        }
                    }
                }
                AsyncEvent::SearchLoaded {
                    request_id,
                    query,
                    page,
                    result,
                } => {
                    if request_id == self.search_request_id && query == self.search_query {
                        self.search_loading = false;
                        match result {
                            Ok((items, has_more)) => {
                                if page > 1 && items.is_empty() {
                                    self.search_has_more = false;
                                } else {
                                    self.search_page = page;
                                    self.search_has_more = has_more && !items.is_empty();
                                    self.search_results = items;
                                }
                            }
                            Err(err) => {
                                // Only a failed first page replaces the visible results/error; a
                                // failed later page keeps the last good page so Retry re-requests
                                // the same page rather than a stale/wrong one.
                                if page == 1 {
                                    self.search_page = page;
                                    self.search_results.clear();
                                    self.search_error = Some(err.clone());
                                }
                                self.set_toast(err);
                            }
                        }
                    }
                }
                AsyncEvent::VideoDetailLoaded {
                    request_id,
                    auto_play_index,
                    result,
                } => {
                    if request_id == self.video_request_id {
                        self.video_loading = false;
                        match result {
                            Ok(detail) => {
                                self.video_error = None;
                                let tracks = detail.to_tracks();
                                self.selected_video_tracks = tracks;
                                self.selected_video = Some(detail);
                                if let Some(idx) = auto_play_index {
                                    let queue_tracks = self.selected_video_tracks.clone();
                                    self.play_queue(queue_tracks, idx);
                                }
                            }
                            Err(err) => {
                                self.video_error = Some(err.clone());
                                self.set_toast(err);
                            }
                        }
                    }
                }
                AsyncEvent::CacheCleared => {
                    self.cache_clearing = false;
                    self.set_toast(t!("toast-cache-cleared").to_string());
                }
                AsyncEvent::AudioReady {
                    request_id,
                    track,
                    decoder,
                    quality_label,
                    local_path,
                } => {
                    if request_id == self.playback_request_id {
                        self.loading_track = false;
                        self.current_quality_label = quality_label;
                        self.current_local_path = local_path;
                        self.current_track = Some(track.clone());
                        if let Some(idx) = self.current_index
                            && let Some(slot) = self.queue.get_mut(idx)
                        {
                            *slot = track.clone();
                        }
                        let (load_seq, finished_seq) =
                            self.audio
                                .load(track.unique_key(), *decoder, track.duration_secs);
                        self.expected_audio_load_seq = load_seq;
                        // `load` samples `finished_seq` atomically with the sequence update so a
                        // finish event from the previous track cannot be mistaken for completion of
                        // the new one.
                        self.last_finished_seq = finished_seq;
                        self.record_history(track);
                        self.prewarm_next_track();
                    }
                }
                AsyncEvent::AudioFailed { request_id, error } => {
                    if request_id == self.playback_request_id {
                        self.loading_track = false;
                        self.current_quality_label.clear();
                        self.current_local_path = None;
                        self.last_finished_seq = self.audio.snapshot().finished_seq;
                        if matches!(self.lyric_status, LyricStatus::Loading) {
                            self.lyric_status = self
                                .lyric_previous_status
                                .take()
                                .unwrap_or(LyricStatus::NotFound);
                        }
                        self.set_toast(error);
                    }
                }
                AsyncEvent::NavUserChecked { auth_epoch, result } => {
                    if auth_epoch != self.auth_epoch {
                        continue;
                    }
                    self.nav_check_pending = false;
                    match result {
                        Ok((user, cookies)) => {
                            self.login_retry_at = None;
                            self.login_retry_attempts = 0;
                            let prev_mid = self.user.as_ref().map(|u| u.mid);
                            let next_mid = user.as_ref().map(|u| u.mid);
                            self.user = user;
                            let auth_cookies =
                                if self.user.is_some() && cookies.contains_key("SESSDATA") {
                                    cookies
                                } else {
                                    HashMap::new()
                                };
                            if self.persisted.cookies != auth_cookies {
                                self.persisted.cookies = auth_cookies;
                                self.save_auth();
                            }
                            if prev_mid != next_mid {
                                self.reset_account_scoped_feeds();
                            }
                            if self.user.is_some() {
                                self.load_bili_fav_folders();
                            } else {
                                self.bili.clear_auth_cookies_sync();
                            }
                        }
                        Err(_) => {
                            // Keep persisted cookies intact across transient startup network
                            // failures and retry with backoff so a temporary outage does not stay
                            // signed out for the whole session.
                            if self.user.is_none()
                                && self.persisted.cookies.contains_key("SESSDATA")
                                && self.login_retry_attempts < 6
                            {
                                self.login_retry_attempts += 1;
                                let secs = (5u64
                                    << self.login_retry_attempts.saturating_sub(1).min(4))
                                .min(60);
                                self.login_retry_at =
                                    Some(Instant::now() + Duration::from_secs(secs));
                            }
                        }
                    }
                }
                AsyncEvent::QrGenerated { request_id, result } => {
                    if request_id == self.qr_request_id {
                        match result {
                            Ok(session) => {
                                self.qr_session = Some(session);
                                self.qr_status_text = t!("status-qr-waiting").to_string();
                                self.qr_last_poll = Instant::now();
                            }
                            Err(err) => {
                                self.qr_poll_active = false;
                                self.qr_status_text = err;
                            }
                        }
                    }
                }
                AsyncEvent::QrPolled { request_id, result } => {
                    if request_id != self.qr_request_id {
                        continue;
                    }
                    self.qr_poll_inflight = false;
                    if !(self.qr_modal_open && self.qr_poll_active) {
                        // Modal closed or the user switched tabs while the poll was in flight.
                        // Drop this result but release the in-flight latch so polling resumes
                        // when they return to the QR tab.
                        continue;
                    }
                    match result {
                        Ok((QrPollStatus::WaitingScan, _)) => {
                            self.qr_status_text = t!("status-qr-waiting").to_string();
                        }
                        Ok((QrPollStatus::ScannedWaitingConfirm, _)) => {
                            self.qr_status_text = t!("status-qr-scanned").to_string();
                        }
                        Ok((QrPollStatus::Expired, _)) => {
                            self.qr_status_text = t!("status-qr-expired").to_string();
                            self.qr_poll_active = false;
                            self.qr_session = None;
                        }
                        Ok((QrPollStatus::Success, new_cookies)) => {
                            self.invalidate_auth_inflight();
                            self.qr_request_id = self.qr_request_id.wrapping_add(1);
                            self.cookie_login_busy = false;
                            if !new_cookies.is_empty() {
                                self.bili.replace_auth_cookies_sync(new_cookies);
                            }
                            let exported = self.bili.export_cookies_sync();
                            self.qr_modal_open = false;
                            self.qr_poll_active = false;
                            self.qr_poll_inflight = false;
                            self.qr_session = None;
                            self.cookie_login_input.clear();
                            self.cookie_login_status.clear();
                            if exported.contains_key("SESSDATA") {
                                self.persisted.cookies = exported;
                                self.save_auth();
                            }
                            // The new account's identity and folders are loaded asynchronously
                            // by `check_login_status`; drop the previous account's state now
                            // so a failed nav check cannot keep old folders linked to the new
                            // credentials.
                            self.user = None;
                            self.reset_account_scoped_feeds();
                            self.set_toast(t!("toast-login-success").to_string());
                            self.check_login_status();
                        }
                        Err(err) => {
                            self.qr_status_text = err;
                        }
                    }
                }
                AsyncEvent::CookieLoginDone { auth_epoch, result } => {
                    if auth_epoch != self.auth_epoch {
                        continue;
                    }
                    self.cookie_login_busy = false;
                    match result {
                        Ok((user, parsed_cookies, maybe_wbi)) => {
                            self.qr_request_id = self.qr_request_id.wrapping_add(1);
                            self.fav_syncing = false;
                            self.fav_syncing_playlist = None;
                            self.bili.replace_auth_cookies_sync(parsed_cookies);
                            if let Some(keys) = maybe_wbi {
                                self.bili.set_wbi_keys_sync(keys);
                            }
                            let cookies = self.bili.export_cookies_sync();
                            let uname = user.uname.clone();
                            self.user = Some(user);
                            self.persisted.cookies = cookies;
                            self.save_auth();
                            self.cookie_login_input.clear();
                            self.cookie_login_status.clear();
                            self.qr_modal_open = false;
                            self.qr_poll_active = false;
                            self.qr_session = None;
                            self.qr_poll_inflight = false;
                            self.reset_account_scoped_feeds();
                            self.load_bili_fav_folders();
                            self.set_toast(
                                t!("toast-cookie-login-success", name = uname.as_str()).to_string(),
                            );
                        }
                        Err(err) => {
                            self.cookie_login_status = err;
                        }
                    }
                }
                AsyncEvent::FavFoldersLoaded {
                    request_id,
                    auth_epoch,
                    is_own,
                    silent: _,
                    result: Ok(folders),
                } => {
                    if is_own {
                        if auth_epoch != self.auth_epoch
                            || self.user.is_none()
                            || request_id != self.own_fav_folders_request_id
                        {
                            continue;
                        }
                        self.bili_own_fav_folders = folders.clone();
                        if self.viewing_own_fav_folders {
                            self.bili_fav_folders_loading = false;
                            self.bili_fav_folders = folders;
                            self.reconcile_fav_folder_selection();
                        }
                    } else if !self.viewing_own_fav_folders
                        && self.public_fav_mid.is_some()
                        && request_id == self.public_fav_folders_request_id
                    {
                        self.bili_fav_folders_loading = false;
                        self.bili_fav_folders = folders;
                        self.reconcile_fav_folder_selection();
                    }
                }
                AsyncEvent::FavFoldersLoaded {
                    request_id,
                    auth_epoch,
                    is_own,
                    silent,
                    result: Err(err),
                } => {
                    if is_own {
                        if auth_epoch != self.auth_epoch
                            || self.user.is_none()
                            || request_id != self.own_fav_folders_request_id
                        {
                            continue;
                        }
                        if self.viewing_own_fav_folders {
                            self.bili_fav_folders_loading = false;
                            if !silent {
                                self.set_toast(err);
                            }
                        }
                    } else if !self.viewing_own_fav_folders
                        && self.public_fav_mid.is_some()
                        && request_id == self.public_fav_folders_request_id
                    {
                        self.bili_fav_folders_loading = false;
                        self.set_toast(err);
                    }
                }
                AsyncEvent::FavTracksLoaded {
                    request_id,
                    folder_id,
                    page,
                    result,
                } => {
                    if request_id == self.fav_tracks_request_id
                        && self.selected_fav_folder_id == Some(folder_id)
                    {
                        self.bili_fav_tracks_loading = false;
                        match result {
                            Ok((tracks, has_more)) => {
                                self.bili_fav_page = page;
                                self.bili_fav_has_more = has_more;
                                if page <= 1 {
                                    self.bili_fav_tracks = tracks;
                                } else {
                                    append_tracks_dedup(&mut self.bili_fav_tracks, &tracks);
                                }
                            }
                            Err(err) => self.set_toast(err),
                        }
                    }
                }
                AsyncEvent::PublicFavImported {
                    request_id,
                    auth_epoch,
                    folder_id,
                    link_folder,
                    result,
                } => {
                    if request_id != self.fav_import_request_id {
                        continue;
                    }
                    self.fav_importing = false;
                    match result {
                        Ok((title, tracks)) => {
                            let is_same_account = link_folder && auth_epoch == self.auth_epoch;
                            if is_same_account
                                && let Some(existing) = Arc::make_mut(&mut self.persisted.playlists)
                                    .iter_mut()
                                    .find(|p| p.linked_fav_id == Some(folder_id))
                            {
                                let count = merge_pulled_fav_tracks(&mut existing.tracks, tracks);
                                let eid = existing.id.clone();
                                let ename = existing.name.clone();
                                self.playlist_selection = PlaylistSelection::Playlist(eid);
                                self.fav_import_input.clear();
                                self.save_library();
                                self.active_tab = NavTab::Playlists;
                                self.set_toast(
                                    t!(
                                        "toast-bili-sync-pull-done",
                                        name = ename.as_str(),
                                        count = count as i64
                                    )
                                    .to_string(),
                                );
                            } else {
                                let count = tracks.len();
                                let id = self.generate_unique_playlist_id("pl_bili");
                                Arc::make_mut(&mut self.persisted.playlists).push(Playlist {
                                    id: id.clone(),
                                    name: title.clone(),
                                    tracks,
                                    created_at: now_unix_secs(),
                                    linked_fav_id: is_same_account.then_some(folder_id),
                                });
                                self.playlist_selection = PlaylistSelection::Playlist(id);
                                self.fav_import_input.clear();
                                self.save_library();
                                self.active_tab = NavTab::Playlists;
                                self.set_toast(
                                    t!(
                                        "toast-fav-imported",
                                        title = title.as_str(),
                                        count = count as i64
                                    )
                                    .to_string(),
                                );
                            }
                        }
                        Err(err) => self.set_toast(err),
                    }
                }
                AsyncEvent::FavSyncPulled {
                    auth_epoch,
                    playlist_id,
                    result,
                } => {
                    if auth_epoch != self.auth_epoch
                        || self.fav_syncing_playlist.as_deref() != Some(playlist_id.as_str())
                    {
                        continue;
                    }
                    self.fav_syncing = false;
                    self.fav_syncing_playlist = None;
                    match result {
                        Ok((_, tracks)) => {
                            if let Some(pl) = Arc::make_mut(&mut self.persisted.playlists)
                                .iter_mut()
                                .find(|p| p.id == playlist_id && p.linked_fav_id.is_some())
                            {
                                let count = merge_pulled_fav_tracks(&mut pl.tracks, tracks);
                                let name = pl.name.clone();
                                self.save_library();
                                self.set_toast(
                                    t!(
                                        "toast-bili-sync-pull-done",
                                        name = name.as_str(),
                                        count = count as i64
                                    )
                                    .to_string(),
                                );
                            }
                        }
                        Err(err) => self.set_toast(err),
                    }
                }
                AsyncEvent::FavDealFinished {
                    auth_epoch,
                    added,
                    result,
                } => {
                    if auth_epoch != self.auth_epoch {
                        continue;
                    }
                    match result {
                        Ok(()) => {
                            let msg = if added {
                                t!("toast-bili-deal-added").to_string()
                            } else {
                                t!("toast-bili-deal-removed").to_string()
                            };
                            self.set_toast(msg);
                            self.refresh_own_fav_folders_silent();
                        }
                        Err(err) => self.set_toast(err),
                    }
                }
                AsyncEvent::PlaylistExportedToBili {
                    auth_epoch,
                    playlist_id,
                    is_new_folder,
                    link_after,
                    result,
                } => {
                    if auth_epoch != self.auth_epoch
                        || self.fav_syncing_playlist.as_deref() != Some(playlist_id.as_str())
                    {
                        continue;
                    }
                    self.fav_syncing = false;
                    self.fav_syncing_playlist = None;
                    match result {
                        Ok((folder, synced, failed)) => {
                            let should_link = link_after && (synced > 0 || failed == 0);
                            let pl_name = if let Some(pl) =
                                Arc::make_mut(&mut self.persisted.playlists)
                                    .iter_mut()
                                    .find(|p| p.id == playlist_id)
                            {
                                if should_link {
                                    pl.linked_fav_id = Some(folder.id);
                                }
                                pl.name.clone()
                            } else {
                                String::new()
                            };
                            if should_link && !pl_name.is_empty() {
                                self.save_library();
                            }
                            let msg = if failed == 0 {
                                t!(
                                    "toast-bili-export-done",
                                    name = pl_name.as_str(),
                                    folder = folder.title.as_str(),
                                    synced = synced as i64
                                )
                                .to_string()
                            } else {
                                t!(
                                    "toast-bili-export-partial",
                                    name = pl_name.as_str(),
                                    folder = folder.title.as_str(),
                                    synced = synced as i64,
                                    failed = failed as i64
                                )
                                .to_string()
                            };
                            self.set_toast(msg);
                            self.refresh_own_fav_folders_silent();
                        }
                        Err(err) => {
                            self.set_toast(err);
                            if is_new_folder && self.user.is_some() {
                                self.refresh_own_fav_folders_silent();
                            }
                        }
                    }
                }
                AsyncEvent::PlaylistsExported {
                    count,
                    path,
                    result,
                } => match result {
                    Ok(()) => {
                        self.set_toast(
                            t!(
                                "toast-exported-playlists",
                                count = count as i64,
                                path = path.as_str()
                            )
                            .to_string(),
                        );
                    }
                    Err(err) => self.set_toast(err),
                },
                AsyncEvent::PlaylistsImported(res) => match res {
                    Ok(imported) => {
                        let mut added = 0usize;
                        for mut pl in imported {
                            let trimmed_name = pl.name.trim().to_string();
                            if trimmed_name.is_empty() {
                                continue;
                            }
                            pl.name = trimmed_name;
                            pl.linked_fav_id = None;
                            let raw_tracks = std::mem::take(&mut pl.tracks);
                            let valid_tracks: Vec<Track> = raw_tracks
                                .into_iter()
                                .filter(|t| !t.bvid.trim().is_empty())
                                .map(|mut t| {
                                    t.cover_url = sanitize_cover_url(&t.cover_url);
                                    t
                                })
                                .collect();
                            append_tracks_dedup(&mut pl.tracks, &valid_tracks);
                            if pl.id.trim().is_empty()
                                || self.persisted.playlists.iter().any(|p| p.id == pl.id)
                            {
                                pl.id = self.generate_unique_playlist_id("pl");
                            }
                            Arc::make_mut(&mut self.persisted.playlists).push(pl);
                            added += 1;
                        }
                        if matches!(&self.playlist_selection, PlaylistSelection::Favorites)
                            && added > 0
                        {
                            self.playlist_selection = self
                                .persisted
                                .playlists
                                .first()
                                .map(|p| PlaylistSelection::Playlist(p.id.clone()))
                                .unwrap_or(PlaylistSelection::Favorites);
                        }
                        self.save_library();
                        self.set_toast(
                            t!("toast-imported-playlists", count = added as i64).to_string(),
                        );
                    }
                    Err(err) => self.set_toast(err),
                },
                AsyncEvent::DownloadFinished { key, token, result } => {
                    if self.download_tokens.get(&key) != Some(&token) {
                        // A newer download for the same key superseded this one. Clean up the
                        // orphaned output file when no active download or saved record owns it.
                        if let Ok(record) = result {
                            let orphan = PathBuf::from(&record.file_path);
                            let active_same_key = self.download_tokens.contains_key(&key);
                            let referenced = self
                                .persisted
                                .downloads
                                .iter()
                                .any(|r| std::path::Path::new(&r.file_path) == orphan);
                            if !active_same_key && !referenced {
                                Self::spawn_remove_files(
                                    &self.rt,
                                    self.evt_tx.clone(),
                                    vec![orphan],
                                );
                            }
                        }
                        continue;
                    }
                    self.download_tokens.remove(&key);
                    let cancelled = self
                        .download_cancels
                        .remove(&key)
                        .is_some_and(|c| c.is_cancelled());
                    if let Some(pages) = self.downloading_keys.get_mut(&key.0) {
                        pages.remove(&key.1);
                        if pages.is_empty() {
                            self.downloading_keys.remove(&key.0);
                        }
                    }
                    if cancelled {
                        // The cancel may land just as the worker finishes successfully; honor it
                        // by discarding the output instead of recording a completed download.
                        if let Ok(record) = &result {
                            let orphan = PathBuf::from(&record.file_path);
                            let referenced = self
                                .persisted
                                .downloads
                                .iter()
                                .any(|r| std::path::Path::new(&r.file_path) == orphan);
                            if !referenced {
                                Self::spawn_remove_files(
                                    &self.rt,
                                    self.evt_tx.clone(),
                                    vec![orphan],
                                );
                            }
                        }
                        self.set_toast(t!("toast-download-cancelled").to_string());
                        continue;
                    }
                    match result {
                        Ok(record) => {
                            let file = record.file_name.clone();
                            let quality = record.quality_label.clone();
                            let new_path = PathBuf::from(&record.file_path);
                            let track = record.to_track();
                            // Old records for this track (e.g. a re-download at a different quality
                            // or a duplicate filename) are about to be replaced; remember their
                            // files so they don't become orphans on disk.
                            let stale_paths: Vec<PathBuf> = self
                                .persisted
                                .downloads
                                .iter()
                                .filter(|r| r.matches_track(&track))
                                .map(|r| PathBuf::from(&r.file_path))
                                .filter(|p| p != &new_path)
                                .collect();
                            {
                                let downloads = Arc::make_mut(&mut self.persisted.downloads);
                                downloads.retain(|r| !r.matches_track(&track));
                                downloads.insert(0, record);
                            }
                            self.pending_removals.retain(|p| p != &new_path);
                            self.save_library();
                            if !stale_paths.is_empty() {
                                // A file currently held open by the audio thread cannot be deleted
                                // on Windows; defer those until playback stops and delete the
                                // rest now.
                                let current_local = self.current_local_path.clone();
                                let stale_paths: Vec<PathBuf> = stale_paths
                                    .into_iter()
                                    .filter(|p| {
                                        !self.persisted.downloads.iter().any(|r| {
                                            std::path::Path::new(&r.file_path) == p.as_path()
                                        })
                                    })
                                    .collect();
                                let (deferred, immediate): (Vec<PathBuf>, Vec<PathBuf>) =
                                    stale_paths
                                        .into_iter()
                                        .partition(|p| current_local.as_ref() == Some(p));
                                if !immediate.is_empty() {
                                    Self::spawn_remove_files(
                                        &self.rt,
                                        self.evt_tx.clone(),
                                        immediate,
                                    );
                                }
                                self.pending_removals.extend(deferred);
                            }
                            self.set_toast(
                                t!(
                                    "toast-download-done",
                                    file = file.as_str(),
                                    quality = quality.as_str()
                                )
                                .to_string(),
                            );
                        }
                        Err(err) => {
                            self.set_toast(
                                t!("toast-download-failed", err = err.as_str()).to_string(),
                            );
                        }
                    }
                }
                AsyncEvent::RemovalRetry(paths) => {
                    for path in paths {
                        let referenced = self
                            .persisted
                            .downloads
                            .iter()
                            .any(|r| std::path::Path::new(&r.file_path) == path);
                        if !referenced && !self.pending_removals.contains(&path) {
                            self.pending_removals.push(path);
                        }
                    }
                }
                AsyncEvent::DownloadDeleted {
                    key,
                    file_path,
                    file_name,
                    result,
                } => match result {
                    Ok(()) => {
                        let downloads = Arc::make_mut(&mut self.persisted.downloads);
                        if remove_download_record(downloads, &key, &file_path) {
                            self.save_library();
                            self.set_toast(
                                t!("toast-download-deleted", file = file_name.as_str()).to_string(),
                            );
                        }
                    }
                    Err(err) => {
                        self.set_toast(
                            t!("toast-download-delete-failed", err = err.as_str()).to_string(),
                        );
                    }
                },
                AsyncEvent::LyricsAutoLoaded {
                    request_id,
                    query,
                    candidates,
                    doc,
                    error,
                } => {
                    if request_id == self.lyric_request_id {
                        if !self.lyric_manual_open {
                            self.lyric_query_input = query;
                        }
                        // Even if the manual dialog is open, surface the auto-matched candidates so
                        // the user can pick one; only the query text must not be clobbered.
                        self.lyric_candidates = candidates;
                        if doc.is_none()
                            && let Some(err) = error
                        {
                            self.set_toast(err);
                        }
                        self.lyric_status = match doc {
                            Some(d) => {
                                let arc_doc = Arc::new(d);
                                self.insert_lyric_cache(&arc_doc);
                                LyricStatus::Loaded(arc_doc)
                            }
                            None => LyricStatus::NotFound,
                        };
                    }
                }
                AsyncEvent::LyricsSearchLoaded {
                    request_id,
                    candidates,
                    error,
                } => {
                    if request_id == self.lyric_request_id {
                        self.lyric_searching = false;
                        self.lyric_candidates = candidates;
                        if let Some(err) = error {
                            self.set_toast(err);
                        }
                    }
                }
                AsyncEvent::LyricsCandidateApplied { request_id, result } => {
                    if request_id == self.lyric_request_id {
                        match result {
                            Ok(doc) => {
                                let arc_doc = Arc::new(doc);
                                self.lyric_previous_status = None;
                                self.lyric_dismissed = false;
                                self.insert_lyric_cache(&arc_doc);
                                self.lyric_status = LyricStatus::Loaded(arc_doc);
                                self.lyric_manual_open = false;
                            }
                            Err(err) => {
                                self.lyric_status = self
                                    .lyric_previous_status
                                    .take()
                                    .unwrap_or(LyricStatus::NotFound);
                                self.set_toast(err);
                            }
                        }
                    }
                }
                AsyncEvent::SystemFontsLoaded(fonts) => {
                    self.system_fonts = fonts;
                }
                AsyncEvent::HotWordsLoaded(result) => {
                    self.hot_words_loading = false;
                    self.hot_words_fetched_at = Some(Instant::now());
                    if let Ok(words) = result
                        && !words.is_empty()
                    {
                        self.hot_words = words;
                    }
                }
                AsyncEvent::UpdateChecked(result) => {
                    self.update_check = match result {
                        Ok(Some(info)) => UpdateCheck::Available {
                            version: info.version,
                            url: info.url,
                        },
                        Ok(None) => UpdateCheck::UpToDate,
                        Err(err) => UpdateCheck::Failed(err),
                    };
                }
            }
        }

        // Prune stale download indicators only after queued completion events have been handled,
        // so a just-finished download is never mistaken for an orphaned file.
        if !self.downloading_keys.is_empty() {
            let cancels = &self.download_cancels;
            let mut stale = Vec::new();
            self.downloading_keys.retain(|bvid, pages| {
                pages.retain(|page, started| {
                    // Borrowing the key avoids allocating a `(String, u32)` per active download
                    // on every tick.
                    let idle = cancels
                        .iter()
                        .find(|((b, p), _)| b == bvid && p == page)
                        .map_or_else(
                            || started.elapsed(),
                            |(_, cancel)| cancel.elapsed_since_activity(),
                        );
                    let alive = idle < DOWNLOAD_KEY_STALE_TTL;
                    if !alive {
                        stale.push((bvid.clone(), *page));
                    }
                    alive
                });
                !pages.is_empty()
            });
            // Cancel workers whose indicator was pruned as stale so they stop writing files.
            if !stale.is_empty() {
                self.set_toast(t!("toast-download-cancelled").to_string());
            }
            for key in stale {
                if let Some(cancel) = self.download_cancels.remove(&key) {
                    cancel.cancel();
                }
                self.download_tokens.remove(&key);
            }
        }
        self.download_cancels.retain(|(bvid, page), cancel| {
            let active = self
                .downloading_keys
                .get(bvid)
                .is_some_and(|pages| pages.contains_key(page));
            if !active {
                cancel.cancel();
            }
            active
        });
        self.download_tokens.retain(|(bvid, page), _| {
            self.downloading_keys
                .get(bvid)
                .is_some_and(|pages| pages.contains_key(page))
        });

        // Periodically flush dirty playback history (at most once every 45s to spare SSD writes)
        if self.history_dirty && self.history_last_flush.elapsed() >= Duration::from_secs(45) {
            self.flush_history_now();
        }

        // Retry the startup/QR nav check after transient network failures while cookies exist.
        if let Some(at) = self.login_retry_at
            && Instant::now() >= at
            && self.user.is_none()
            && !self.nav_check_pending
            && self.persisted.cookies.contains_key("SESSDATA")
        {
            self.check_login_status();
        }

        // Poll QR code every 2 seconds while the modal is on the QR tab, with a single
        // in-flight request at a time.
        if self.qr_modal_open
            && self.qr_poll_active
            && let Some(ref session) = self.qr_session
            && !self.qr_poll_inflight
            && self.qr_last_poll.elapsed() >= Duration::from_secs(2)
        {
            self.qr_last_poll = Instant::now();
            self.qr_poll_inflight = true;
            let req_id = self.qr_request_id;
            let key = session.qrcode_key.clone();
            let bili = self.bili.clone();
            let tx = self.evt_tx.clone();
            self.rt.spawn(async move {
                let res = bili.poll_login_qr(&key).await.map_err(|e| e.to_string());
                tx.send(AsyncEvent::QrPolled {
                    request_id: req_id,
                    result: res,
                });
            });
        }

        // Refresh audio playback snapshot
        let mut snap = self.audio.snapshot();
        if snap.finished_seq != self.last_finished_seq {
            self.last_finished_seq = snap.finished_seq;
            if !self.loading_track && snap.load_seq == self.expected_audio_load_seq {
                self.handle_natural_track_end();
                // Advancing clears/reloads the audio snapshot; re-read it so the first frame after
                // a natural track end does not display the previous track at full progress.
                snap = self.audio.snapshot();
            }
        }
        if let Some(ref err) = snap.last_error
            && snap.error_seq != self.audio_snap.error_seq
        {
            self.set_toast(err.as_ref());
        }
        self.audio_snap = snap;
    }

    fn has_active_spinner(&self) -> bool {
        self.loading_track
            || self.discover_loading
            || self.search_loading
            || self.video_loading
            || self.bili_fav_folders_loading
            || self.bili_fav_tracks_loading
            || self.fav_importing
            || self.fav_syncing
            || self.fav_syncing_playlist.is_some()
            || self.lyric_searching
            || matches!(self.lyric_status, LyricStatus::Loading)
            || self.cookie_login_busy
            || self.cache_clearing
            || (self.qr_modal_open && self.qr_poll_active && self.qr_session.is_none())
    }

    /// Returns the optimal next repaint interval, or `None` when idle so CPUI sleeps at 0% CPU
    /// and returns idle presentation buffers to the OS until woken by input, spinner animation,
    /// or `Waker`.
    pub fn next_repaint_interval(&self) -> Option<Duration> {
        let spinner = if self.has_active_spinner() {
            Some(SPINNER_REPAINT_INTERVAL)
        } else {
            None
        };
        let playback = if self.audio_snap.is_playing {
            Some(PLAYBACK_PROGRESS_INTERVAL)
        } else {
            None
        };
        let qr = if self.qr_modal_open && self.qr_poll_active {
            Some(Duration::from_secs(2))
        } else {
            None
        };
        // A pending login retry, a dirty history flush deadline, and stale-download reaping all
        // depend on `tick()` running; without a repaint request the app would sleep and never
        // perform them until the user interacted.
        let login_retry = self
            .login_retry_at
            .filter(|_| self.user.is_none() && !self.nav_check_pending)
            .map(|at| {
                at.saturating_duration_since(Instant::now())
                    .max(Duration::from_millis(10))
            });
        let history_flush = if self.history_dirty {
            Some(
                (self.history_last_flush + Duration::from_secs(45))
                    .saturating_duration_since(Instant::now())
                    .max(Duration::from_millis(10)),
            )
        } else {
            None
        };
        let downloads = if self.downloading_keys.is_empty() {
            None
        } else {
            Some(Duration::from_secs(15))
        };
        [spinner, playback, qr, login_retry, history_flush, downloads]
            .into_iter()
            .flatten()
            .min()
    }
}

impl Drop for AppState {
    fn drop(&mut self) {
        self.save_persisted_sync();
        self.audio.shutdown();
        let pending = std::mem::take(&mut self.pending_removals);
        for path in pending {
            let referenced = self
                .persisted
                .downloads
                .iter()
                .any(|r| std::path::Path::new(&r.file_path) == path);
            if !referenced {
                // Single quick attempt only: retry sleeps here would block app exit on the UI
                // thread. Files still held by AV/scanner handles are left for the next startup.
                let _ = std::fs::remove_file(&path);
            }
        }
        if let Some(rt) = self.rt_owner.take() {
            rt.shutdown_timeout(Duration::from_millis(400));
        }
        crate::logging::info("blm-rs shutting down");
        crate::logging::flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_playlist_selection_tracks_created_and_deleted_playlists() {
        let _guard = crate::i18n::GLOBAL_LANG_TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut st = AppState::new_for_test();
        Arc::make_mut(&mut st.persisted.playlists).clear();
        st.playlist_selection = PlaylistSelection::Favorites;
        assert!(st.create_playlist("List A".to_string()));
        let id_a = match &st.playlist_selection {
            PlaylistSelection::Playlist(id) => id.clone(),
            PlaylistSelection::Favorites => panic!("created playlist should be selected"),
        };
        assert!(st.create_playlist("List B".to_string()));
        let id_b = match &st.playlist_selection {
            PlaylistSelection::Playlist(id) => id.clone(),
            PlaylistSelection::Favorites => panic!("created playlist should be selected"),
        };
        assert_ne!(id_a, id_b);

        st.delete_playlist(&id_b);
        assert_eq!(
            st.playlist_selection,
            PlaylistSelection::Playlist(id_a.clone())
        );
        st.delete_playlist(&id_a);
        assert_eq!(st.playlist_selection, PlaylistSelection::Favorites);
    }

    #[test]
    fn test_lyric_track_key_stable_across_cid_resolution() {
        let mut unresolved = Track {
            bvid: "BV1xx411c7mD".to_string(),
            aid: 123,
            cid: 0,
            page: 1,
            title: "Song".to_string(),
            raw_title: "Song".to_string(),
            part_title: None,
            artist: "Artist".to_string(),
            artist_mid: 456,
            duration_secs: 200,
            cover_url: String::new(),
        };
        let key_before = lyric_track_key(&unresolved);
        unresolved.cid = 987654321;
        let key_after = lyric_track_key(&unresolved);
        assert_eq!(key_before, key_after);
        assert_eq!(key_before, "BV1xx411c7mD:p1");

        let mut page2 = unresolved.clone();
        page2.page = 2;
        assert_ne!(lyric_track_key(&page2), key_before);
        assert_eq!(lyric_track_key(&page2), "BV1xx411c7mD:p2");
    }

    #[test]
    fn test_backfill_track_from_download_fills_missing_metadata_only() {
        let rec = DownloadRecord {
            key: "BV1xx411c7mD:987654".to_string(),
            bvid: "BV1xx411c7mD".to_string(),
            aid: 123,
            cid: 987654,
            page: 1,
            title: "Song".to_string(),
            raw_title: "Song".to_string(),
            artist: "Artist".to_string(),
            artist_mid: 456,
            cover_url: "https://i0.hdslb.com/a.jpg".to_string(),
            duration_secs: 200,
            part_title: Some("P1".to_string()),
            file_name: "Song.flac".to_string(),
            file_path: "C:/music/Song.flac".to_string(),
            quality_label: "Hi-Res".to_string(),
            size_bytes: 1024,
            downloaded_at: 1_700_000_000,
        };
        let mut placeholder = Track {
            bvid: rec.bvid.clone(),
            aid: 0,
            cid: 0,
            page: 1,
            title: rec.title.clone(),
            raw_title: rec.raw_title.clone(),
            part_title: None,
            artist: rec.artist.clone(),
            artist_mid: 0,
            duration_secs: 0,
            cover_url: String::new(),
        };
        AppState::backfill_track_from_download(&mut placeholder, &rec);
        assert_eq!(placeholder.aid, 123);
        assert_eq!(placeholder.cid, 987654);
        assert_eq!(placeholder.duration_secs, 200);
        assert_eq!(placeholder.cover_url, rec.cover_url);
        assert_eq!(placeholder.part_title.as_deref(), Some("P1"));
        assert!(rec.matches_track(&placeholder));

        // Existing resolved values win over the record.
        let mut resolved = Track {
            aid: 999,
            cid: 111,
            duration_secs: 50,
            cover_url: "https://i0.hdslb.com/existing.jpg".to_string(),
            part_title: Some("Existing".to_string()),
            ..placeholder
        };
        AppState::backfill_track_from_download(&mut resolved, &rec);
        assert_eq!(resolved.aid, 999);
        assert_eq!(resolved.cid, 111);
        assert_eq!(resolved.duration_secs, 50);
        assert_eq!(resolved.cover_url, "https://i0.hdslb.com/existing.jpg");
        assert_eq!(resolved.part_title.as_deref(), Some("Existing"));
    }

    #[test]
    fn test_apply_detail_page_metadata_updates_identity_on_fallback() {
        let detail = VideoDetail {
            bvid: "BV1fallback".to_string(),
            aid: 42,
            title: "Multi".to_string(),
            desc: "desc".to_string(),
            artist: "Up".to_string(),
            artist_mid: 7,
            cover_url: "https://i0.hdslb.com/cover.jpg".to_string(),
            duration_secs: 300,
            pages: vec![
                crate::models::VideoPage {
                    cid: 111,
                    page: 1,
                    part: "Intro".to_string(),
                    duration_secs: 120,
                },
                crate::models::VideoPage {
                    cid: 222,
                    page: 2,
                    part: "Main".to_string(),
                    duration_secs: 180,
                },
            ],
        };
        let mut track = Track {
            bvid: detail.bvid.clone(),
            aid: 0,
            cid: 0,
            page: 9,
            title: "Multi".to_string(),
            raw_title: "Multi".to_string(),
            part_title: None,
            artist: "Up".to_string(),
            artist_mid: 0,
            duration_secs: 0,
            cover_url: String::new(),
        };
        apply_detail_page_metadata(&mut track, &detail);
        assert_eq!(track.page, 1);
        assert_eq!(track.cid, 111);
        assert_eq!(track.duration_secs, 120);
        assert_eq!(track.cover_url, detail.cover_url);
        assert_eq!(track.part_title.as_deref(), Some("Intro"));

        let mut exact = track.clone();
        exact.page = 2;
        exact.part_title = None;
        apply_detail_page_metadata(&mut exact, &detail);
        assert_eq!(exact.page, 2);
        assert_eq!(exact.cid, 222);
        assert_eq!(exact.part_title.as_deref(), Some("Main"));
    }

    #[test]
    fn test_remove_download_record_requires_matching_key_and_path() {
        let rec = DownloadRecord {
            key: "BV1xx:1".to_string(),
            bvid: "BV1xx".to_string(),
            aid: 1,
            cid: 2,
            page: 1,
            title: "Song".to_string(),
            raw_title: "Song".to_string(),
            artist: "Artist".to_string(),
            artist_mid: 3,
            cover_url: String::new(),
            duration_secs: 100,
            part_title: None,
            file_name: "Song.m4a".to_string(),
            file_path: "C:/music/Song.m4a".to_string(),
            quality_label: "High".to_string(),
            size_bytes: 10,
            downloaded_at: 1,
        };
        let mut downloads = vec![rec.clone()];
        assert!(!remove_download_record(
            &mut downloads,
            "wrong-key",
            &rec.file_path
        ));
        assert!(!remove_download_record(
            &mut downloads,
            &rec.key,
            "C:/music/other.m4a"
        ));
        assert_eq!(downloads.len(), 1);

        let mut replacement = rec.clone();
        replacement.file_path = "C:/music/Song-new.m4a".to_string();
        downloads.insert(0, replacement);
        assert!(remove_download_record(
            &mut downloads,
            &rec.key,
            &rec.file_path
        ));
        assert_eq!(downloads.len(), 1);
        assert_eq!(downloads[0].file_path, "C:/music/Song-new.m4a");
    }

    #[test]
    fn test_lyric_loading_keeps_spinner_active() {
        let _guard = crate::i18n::GLOBAL_LANG_TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut st = AppState::new_for_test();
        st.loading_track = false;
        st.discover_loading = false;
        st.search_loading = false;
        st.video_loading = false;
        st.bili_fav_folders_loading = false;
        st.bili_fav_tracks_loading = false;
        st.fav_importing = false;
        st.fav_syncing = false;
        st.fav_syncing_playlist = None;
        st.lyric_searching = false;
        st.cookie_login_busy = false;
        st.audio_snap.is_playing = false;
        st.qr_modal_open = false;
        st.lyric_status = LyricStatus::Idle;
        assert!(st.next_repaint_interval().is_none());
        st.lyric_status = LyricStatus::Loading;
        assert!(st.has_active_spinner());
        assert!(st.next_repaint_interval().is_some());
    }

    #[test]
    fn test_append_tracks_dedup_and_merge_pulled_preserves_multipage() {
        let resolved_p1 = Track {
            bvid: "BV1multi".to_string(),
            aid: 1,
            cid: 111,
            page: 1,
            title: "Song P1".to_string(),
            raw_title: "Song P1".to_string(),
            part_title: Some("P1".to_string()),
            artist: "Up".to_string(),
            artist_mid: 1,
            duration_secs: 180,
            cover_url: String::new(),
        };
        let resolved_p2 = Track {
            cid: 222,
            page: 2,
            part_title: Some("P2".to_string()),
            ..resolved_p1.clone()
        };
        let placeholder_p1 = Track {
            bvid: "bv1multi".to_string(),
            cid: 0,
            page: 1,
            part_title: None,
            ..resolved_p1.clone()
        };

        // Resolved in queue blocks placeholder for same (bvid, page), allows distinct page 2
        let mut queue = vec![resolved_p1.clone()];
        let added = append_tracks_dedup(&mut queue, &[placeholder_p1.clone(), resolved_p2.clone()]);
        assert_eq!(added, 1);
        assert_eq!(queue.len(), 2);

        // Pull merge keeps local-only multi-P tracks and appends remote-only parts
        let remote_p3 = Track {
            cid: 333,
            page: 3,
            part_title: Some("P3".to_string()),
            ..resolved_p2.clone()
        };
        let mut local_pl = vec![resolved_p1, resolved_p2];
        let count = merge_pulled_fav_tracks(
            &mut local_pl,
            vec![placeholder_p1, remote_p3.clone(), remote_p3],
        );
        assert_eq!(count, 3);
        assert_eq!(local_pl[0].cid, 111);
        assert_eq!(local_pl[1].cid, 222);
        assert_eq!(local_pl[2].cid, 333);
    }

    #[test]
    fn test_remove_queue_active_track_preserves_sequential_next_and_mute_low_vol() {
        // `new_for_test` re-installs the persisted UI language, so serialize with the i18n and
        // UI harness tests to avoid clobbering their global language mid-assertion.
        let _guard = crate::i18n::GLOBAL_LANG_TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut st = AppState::new_for_test();
        assert!(!st.muted && st.persisted.settings.volume > 0.1);
        let mk = |bvid: &str| Track {
            bvid: bvid.to_string(),
            aid: 1,
            cid: 10,
            page: 1,
            title: bvid.to_string(),
            raw_title: bvid.to_string(),
            part_title: None,
            artist: "Up".to_string(),
            artist_mid: 1,
            duration_secs: 180,
            cover_url: String::new(),
        };
        st.queue = vec![mk("BV1A"), mk("BV1B"), mk("BV1C")];
        st.current_index = Some(1);
        st.persisted.settings.repeat_mode = RepeatMode::Sequential;
        st.remove_queue_index(1);
        assert_eq!(st.current_index, None);
        assert_eq!(st.pending_next_index, Some(1));
        st.remove_queue_index(0);
        assert_eq!(st.pending_next_index, Some(0));

        // Low non-zero volume should survive mute + unmute without jumping to 0.2
        st.set_volume(0.05);
        assert!(!st.muted);
        st.toggle_mute();
        assert!(st.muted);
        st.toggle_mute();
        assert!(!st.muted);
        assert!((st.persisted.settings.volume - 0.05).abs() < 1e-4);

        // Dragging slider to 0.0 preserves pre_mute_volume; cold-start fallback unmutes to 0.5
        st.set_volume(0.0);
        assert!(st.muted);
        st.toggle_mute();
        assert!(!st.muted);
        assert!((st.persisted.settings.volume - 0.05).abs() < 1e-4);

        st.pre_mute_volume = 0.0;
        st.muted = true;
        st.toggle_mute();
        assert!(!st.muted);
        assert!((st.persisted.settings.volume - 0.5).abs() < 1e-4);

        // create_playlist_with_track uses playlist name in toast without unresolved $name
        let ok = st.create_playlist_with_track("Study Mix".to_string(), mk("BV1D"));
        assert!(ok);
        let toasts = st.drain_toasts();
        assert!(
            toasts
                .iter()
                .any(|msg| msg.contains("Study Mix") && !msg.contains("$name"))
        );

        // Unresolved rows match favorites by page and only remove the matching part, never every
        // favorited part of a multi-part video.
        let mut part2 = mk("BV1multiP");
        part2.cid = 222;
        part2.page = 2;
        st.toggle_favorite(part2.clone());
        assert!(!st.is_favorite("BV1multiP", 1, 0));
        assert!(st.is_favorite("BV1multiP", 2, 0));
        assert!(!st.is_favorite("BV1multiP", 1, 111));
        let mut search_placeholder = mk("BV1multiP");
        search_placeholder.cid = 0;
        search_placeholder.page = 1;
        st.toggle_favorite(search_placeholder.clone());
        assert!(st.is_favorite("BV1multiP", 1, 0));
        st.toggle_favorite(search_placeholder);
        assert!(!st.is_favorite("BV1multiP", 1, 0));
        assert_eq!(st.persisted.favorites.len(), 1);
        assert!(st.persisted.favorites[0].same_item(&part2));

        // merge_pulled_fav_tracks deduplicates repeated remote BVIDs cleanly
        let mut pl_tracks = vec![part2];
        let mut r1 = mk("BV1multiP");
        r1.cid = 0;
        let r2 = mk("bv1multip");
        let r3 = mk("BV1newOne");
        let count = merge_pulled_fav_tracks(&mut pl_tracks, vec![r1, r2, r3]);
        assert_eq!(count, 3);
        assert_eq!(pl_tracks[0].cid, 222);
        assert_eq!(pl_tracks[2].bvid, "BV1newOne");

        // clear_queue drops pending_next_index and adjust_lyric_offset prunes exact 0.0
        st.current_track = Some(mk("BV1E"));
        st.adjust_lyric_offset(0.5);
        assert_eq!(st.lyric_offsets.len(), 1);
        st.adjust_lyric_offset(-0.5);
        assert!(st.lyric_offsets.is_empty());
        st.clear_queue();
        assert!(st.pending_next_index.is_none());
        assert!(st.current_track.is_none());
        assert!(!st.audio_snap.is_playing);

        // Switching to a new track stops previous playback state instead of leaving it playing.
        st.audio_snap.is_playing = true;
        st.audio_snap.is_loaded = true;
        st.audio_snap.position_secs = 42.0;
        st.audio_snap.track_key = Some(Arc::from("old:1"));
        st.start_loading_track(mk("BV1F"));
        assert!(st.loading_track);
        assert!(!st.audio_snap.is_playing);
        assert!(!st.audio_snap.is_loaded);
        assert_eq!(st.audio_snap.position_secs, 0.0);
        assert!(st.audio_snap.track_key.is_none());

        st.audio.shutdown();
    }

    #[test]
    fn test_sequential_prev_after_removing_active_track() {
        let _guard = crate::i18n::GLOBAL_LANG_TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut st = AppState::new_for_test();
        let mk = |bvid: &str| Track {
            bvid: bvid.to_string(),
            aid: 1,
            cid: 10,
            page: 1,
            title: bvid.to_string(),
            raw_title: bvid.to_string(),
            part_title: None,
            artist: "Up".to_string(),
            artist_mid: 1,
            duration_secs: 180,
            cover_url: String::new(),
        };
        st.queue = vec![mk("BV1A"), mk("BV1B"), mk("BV1C")];
        st.current_index = Some(1);
        st.persisted.settings.repeat_mode = RepeatMode::Sequential;
        st.remove_queue_index(1);
        assert_eq!(st.current_index, None);
        assert_eq!(st.pending_next_index, Some(1));
        // Previously this returned early (None => return); it should step to the prior track.
        st.prev_track();
        assert_eq!(st.current_index, Some(0));
        st.audio.shutdown();
    }

    #[test]
    fn test_superseded_download_finish_keeps_newer_token() {
        let _guard = crate::i18n::GLOBAL_LANG_TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut st = AppState::new_for_test();
        let key = ("BV1tok".to_string(), 1u32);
        st.downloading_keys
            .insert("BV1tok".to_string(), HashMap::from([(1, Instant::now())]));
        st.download_tokens.insert(key.clone(), 2);
        st.download_cancels
            .insert(key.clone(), DownloadCancel::new());
        let record = DownloadRecord {
            key: "BV1tok:111".to_string(),
            bvid: "BV1tok".to_string(),
            aid: 1,
            cid: 111,
            page: 1,
            title: "Old".to_string(),
            raw_title: "Old".to_string(),
            artist: "A".to_string(),
            artist_mid: 0,
            cover_url: String::new(),
            duration_secs: 60,
            part_title: None,
            file_name: "old.flac".to_string(),
            file_path: "nonexistent-old-download.flac".to_string(),
            quality_label: "FLAC".to_string(),
            size_bytes: 1,
            downloaded_at: 1,
        };
        st.evt_tx.send(AsyncEvent::DownloadFinished {
            key: key.clone(),
            token: 1,
            result: Ok(record),
        });
        st.tick();
        assert_eq!(st.download_tokens.get(&key), Some(&2));
        assert!(st.downloading_keys.contains_key("BV1tok"));
        assert!(st.persisted.downloads.is_empty());
        st.audio.shutdown();
    }

    #[test]
    fn test_manual_lyric_query_not_clobbered_by_auto_result() {
        let _guard = crate::i18n::GLOBAL_LANG_TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut st = AppState::new_for_test();
        st.lyric_request_id = 7;
        st.lyric_manual_open = true;
        st.lyric_query_input = "custom query".to_string();
        st.evt_tx.send(AsyncEvent::LyricsAutoLoaded {
            request_id: 7,
            query: "auto query".to_string(),
            candidates: Vec::new(),
            doc: None,
            error: None,
        });
        st.tick();
        assert_eq!(st.lyric_query_input, "custom query");
        st.audio.shutdown();
    }

    #[test]
    fn test_failed_lyric_candidate_restores_previous_status() {
        let _guard = crate::i18n::GLOBAL_LANG_TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut st = AppState::new_for_test();
        st.lyric_request_id = 9;
        st.lyric_previous_status = Some(LyricStatus::Idle);
        st.lyric_status = LyricStatus::Loading;
        st.evt_tx.send(AsyncEvent::LyricsCandidateApplied {
            request_id: 9,
            result: Err("offline".to_string()),
        });
        st.tick();
        assert!(matches!(st.lyric_status, LyricStatus::Idle));
        assert!(st.lyric_previous_status.is_none());
        st.audio.shutdown();
    }

    #[test]
    fn test_manual_lyric_search_supersedes_inflight_search() {
        let _guard = crate::i18n::GLOBAL_LANG_TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut st = AppState::new_for_test();
        st.lyric_request_id = 7;
        st.lyric_query_input = "first".to_string();

        let (first_id, first_query, _) = st.prepare_manual_lyrics_search().unwrap();
        assert_eq!(first_id, 8);
        assert_eq!(first_query, "first");
        assert!(st.lyric_searching);

        st.lyric_query_input = "second".to_string();
        let (second_id, second_query, _) = st.prepare_manual_lyrics_search().unwrap();
        assert_eq!(second_id, 9);
        assert_eq!(second_query, "second");
        assert!(st.lyric_searching);
        st.audio.shutdown();
    }

    #[test]
    fn test_sequential_next_prev_stop_at_queue_ends() {
        let _guard = crate::i18n::GLOBAL_LANG_TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut st = AppState::new_for_test();
        let mk = |bvid: &str| Track {
            bvid: bvid.to_string(),
            aid: 1,
            cid: 10,
            page: 1,
            title: bvid.to_string(),
            raw_title: bvid.to_string(),
            part_title: None,
            artist: "Up".to_string(),
            artist_mid: 1,
            duration_secs: 180,
            cover_url: String::new(),
        };
        st.queue = vec![mk("BV1A"), mk("BV1B")];
        st.persisted.settings.repeat_mode = RepeatMode::Sequential;

        st.current_index = Some(1);
        st.next_track();
        assert_eq!(
            st.current_index,
            Some(1),
            "next at last track must not wrap"
        );

        st.current_index = Some(0);
        st.audio_snap.is_loaded = false;
        st.prev_track();
        assert_eq!(
            st.current_index,
            Some(0),
            "prev at first track must not wrap"
        );

        st.audio.shutdown();
    }

    #[test]
    fn test_repaint_interval_covers_login_retry_and_history_flush() {
        let _guard = crate::i18n::GLOBAL_LANG_TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut st = AppState::new_for_test();
        st.discover_loading = false;
        st.search_loading = false;
        st.video_loading = false;
        st.bili_fav_folders_loading = false;
        st.bili_fav_tracks_loading = false;
        st.fav_importing = false;
        st.fav_syncing = false;
        st.fav_syncing_playlist = None;
        st.lyric_searching = false;
        st.cookie_login_busy = false;
        st.qr_modal_open = false;
        st.lyric_status = LyricStatus::Idle;
        st.audio_snap.is_playing = false;
        st.history_dirty = false;
        st.login_retry_at = None;
        st.downloading_keys.clear();
        st.user = None;
        st.nav_check_pending = false;
        assert!(st.next_repaint_interval().is_none());

        st.login_retry_at = Some(Instant::now() + Duration::from_secs(5));
        assert!(
            st.next_repaint_interval().is_some(),
            "pending login retry must schedule a repaint"
        );
        st.login_retry_at = None;

        st.history_dirty = true;
        st.history_last_flush = Instant::now() - Duration::from_secs(50);
        assert!(
            st.next_repaint_interval().is_some(),
            "dirty history must schedule a flush repaint"
        );

        st.audio.shutdown();
    }
}
