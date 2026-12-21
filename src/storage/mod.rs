//! Atomic split-file persistence for settings, library, history, and credentials.

use anyhow::{Context, Error, Result};
use cpui::t;
use directories::BaseDirs;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
use std::sync::atomic::AtomicBool;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::models::{AppSettings, DownloadRecord, Playlist, Track};

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PersistedData {
    pub settings: AppSettings,
    /// Shared with [`SavePatch`] so queueing a background save is a refcount bump instead of
    /// cloning the entire library/history on every edit.
    pub favorites: Arc<Vec<Track>>,
    pub playlists: Arc<Vec<Playlist>>,
    /// Downloaded-track metadata; rides the `library` slice for persistence.
    #[serde(default)]
    pub downloads: Arc<Vec<DownloadRecord>>,
    pub history: Arc<Vec<Track>>,
    pub cookies: HashMap<String, String>,
}

/// Classification of a startup persistence loading problem.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadIssueKind {
    /// File could not be parsed or read and was quarantined to `backup_path` when possible.
    Corrupt { backup_path: Option<PathBuf> },
    /// Windows DPAPI credentials could not be decrypted by this PC/user; original file kept intact.
    #[cfg(windows)]
    AuthDecryptFailed,
    /// The OS keyring is unavailable; credentials remain in a private fallback file.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    AuthKeyringUnavailable,
    /// Credentials stored in the OS keyring could not be decoded.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    AuthKeyringCorrupt,
}

/// A data file that failed to load or decrypt cleanly during startup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadIssue {
    pub file_name: String,
    pub kind: LoadIssueKind,
}

#[derive(Debug, Default)]
pub struct LoadReport {
    pub data: PersistedData,
    pub issues: Vec<LoadIssue>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct LibraryFile {
    #[serde(default)]
    favorites: Vec<Track>,
    #[serde(default)]
    playlists: Vec<Playlist>,
    #[serde(default)]
    downloads: Vec<DownloadRecord>,
}

#[derive(Serialize)]
struct LibraryFileRef<'a> {
    favorites: &'a [Track],
    playlists: &'a [Playlist],
    downloads: &'a [DownloadRecord],
}

type LibrarySlice<'a> = (&'a [Track], &'a [Playlist], &'a [DownloadRecord], u64);

/// File names backing each persistence slice, indexed `[settings, library, history, auth]`.
const SLICE_FILE_NAMES: [&str; 4] = ["settings.json", "library.json", "history.json", "auth.json"];

/// Returned when a save skipped one or more slices because their file failed to load at startup.
/// Retrying cannot succeed until the next launch loads a clean file, so callers should acknowledge
/// (drop) the affected slices instead of looping on the same permanent failure.
#[derive(Debug, Clone)]
pub struct SliceSaveRefused {
    /// Human-readable summary naming the refused files.
    pub message: String,
}

impl std::fmt::Display for SliceSaveRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for SliceSaveRefused {}

/// Shared favorites + playlists + downloads snapshot carried by a [`SavePatch`].
pub type LibraryPatch = (
    Arc<Vec<Track>>,
    Arc<Vec<Playlist>>,
    Arc<Vec<DownloadRecord>>,
);

/// Surgical persistence patch containing only the modified slices, avoiding cloning the entire
/// library/history on frequent settings updates (e.g., dragging volume or EQ sliders).
#[derive(Debug, Default, Clone)]
pub struct SavePatch {
    pub settings: Option<AppSettings>,
    pub library: Option<LibraryPatch>,
    pub history: Option<Arc<Vec<Track>>>,
    pub auth: Option<HashMap<String, String>>,
}

impl SavePatch {
    pub fn settings(settings: AppSettings) -> Self {
        Self {
            settings: Some(settings),
            ..Default::default()
        }
    }

    pub fn library(
        favorites: Arc<Vec<Track>>,
        playlists: Arc<Vec<Playlist>>,
        downloads: Arc<Vec<DownloadRecord>>,
    ) -> Self {
        Self {
            library: Some((favorites, playlists, downloads)),
            ..Default::default()
        }
    }

    pub fn history(history: Arc<Vec<Track>>) -> Self {
        Self {
            history: Some(history),
            ..Default::default()
        }
    }

    pub fn auth(cookies: HashMap<String, String>) -> Self {
        Self {
            auth: Some(cookies),
            ..Default::default()
        }
    }

    pub fn merge(&mut self, newer: Self) {
        if newer.settings.is_some() {
            self.settings = newer.settings;
        }
        if newer.library.is_some() {
            self.library = newer.library;
        }
        if newer.history.is_some() {
            self.history = newer.history;
        }
        if newer.auth.is_some() {
            self.auth = newer.auth;
        }
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.settings.is_none()
            && self.library.is_none()
            && self.history.is_none()
            && self.auth.is_none()
    }
}

/// Bitmask indicating which split data files need to be written (avoids write amplification).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SaveMask {
    pub settings: bool,
    pub library: bool,
    pub history: bool,
    pub auth: bool,
}

impl SaveMask {
    #[cfg(test)]
    pub const fn all() -> Self {
        Self {
            settings: true,
            library: true,
            history: true,
            auth: true,
        }
    }

    pub const fn settings() -> Self {
        Self {
            settings: true,
            library: false,
            history: false,
            auth: false,
        }
    }

    pub const fn library() -> Self {
        Self {
            settings: false,
            library: true,
            history: false,
            auth: false,
        }
    }

    pub const fn history() -> Self {
        Self {
            settings: false,
            library: false,
            history: true,
            auth: false,
        }
    }

    pub const fn auth() -> Self {
        Self {
            settings: false,
            library: false,
            history: false,
            auth: true,
        }
    }

    pub fn merge(&mut self, other: Self) {
        self.settings |= other.settings;
        self.library |= other.library;
        self.history |= other.history;
        self.auth |= other.auth;
    }

    #[must_use]
    pub fn is_empty(self) -> bool {
        !self.settings && !self.library && !self.history && !self.auth
    }
}

#[derive(Debug, Clone)]
pub struct AppStorage {
    data_dir: PathBuf,
    /// Guards all slice writes and records the latest committed sequence number per slice
    /// (`[settings, library, history, auth]`) so out-of-order async tasks cannot overwrite newer
    /// synchronous saves.
    write_lock: Arc<Mutex<[u64; 4]>>,
    /// Slices whose existing on-disk file could not be read at startup; writes are refused for
    /// those slices so defaults cannot overwrite potentially healthy data.
    load_failed: Arc<Mutex<[bool; 4]>>,
    #[cfg(windows)]
    auth_preserve_checked: Arc<AtomicBool>,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    keyring_warned: Arc<AtomicBool>,
}

impl AppStorage {
    /// Initializes storage using the OS standard user data directory by default
    /// (`%LOCALAPPDATA%\blm-rs` on Windows, `~/Library/Application Support/blm-rs` on macOS,
    /// `~/.local/share/blm-rs` on Linux).
    ///
    /// **Portable mode** activates automatically when a `blm-data/` directory (or `.portable`
    /// marker file) is already present next to the executable (as shipped in Portable ZIP /
    /// tarball releases).
    pub fn new() -> Result<Self> {
        let data_dir = resolve_default_data_dir()?;
        // Remove any `*.tmp` files left behind by a crash mid-write (the process is single-instance
        // by the time storage opens, so these are never another live instance's in-flight temp).
        clean_stale_temp_files(&data_dir);
        Ok(Self::for_dir(data_dir))
    }

    pub(crate) fn for_dir(data_dir: PathBuf) -> Self {
        Self {
            data_dir,
            write_lock: Arc::new(Mutex::new([0; 4])),
            load_failed: Arc::new(Mutex::new([false; 4])),
            #[cfg(windows)]
            auth_preserve_checked: Arc::new(AtomicBool::new(false)),
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            keyring_warned: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn settings_path(&self) -> PathBuf {
        self.data_dir.join("settings.json")
    }

    pub fn library_path(&self) -> PathBuf {
        self.data_dir.join("library.json")
    }

    pub fn history_path(&self) -> PathBuf {
        self.data_dir.join("history.json")
    }

    pub fn auth_path(&self) -> PathBuf {
        self.data_dir.join("auth.json")
    }

    fn auth_exists(&self) -> bool {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            if self.auth_path().exists() {
                return true;
            }
            // An undecodable or empty keyring secret does not represent usable credentials; treat
            // it as absent so legacy `state.json` auth can still be restored instead of being
            // discarded during migration.
            match auth_keyring::read(&self.data_dir) {
                auth_keyring::Read::Found(secret) => {
                    serde_json::from_str::<HashMap<String, String>>(&secret)
                        .is_ok_and(|cookies| !cookies.is_empty())
                }
                _ => false,
            }
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            self.auth_path().exists()
        }
    }

    pub fn legacy_state_path(&self) -> PathBuf {
        self.data_dir.join("state.json")
    }

    pub fn legacy_migration_marker_path(&self) -> PathBuf {
        self.data_dir.join(".legacy-migrated")
    }

    /// Highest committed per-slice sequence fence. Callers assigning their own save sequence
    /// numbers must start above this value so new saves are not treated as stale.
    #[must_use]
    pub fn fence_floor(&self) -> u64 {
        let written = self
            .write_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        written.iter().copied().max().unwrap_or(0)
    }

    pub fn cover_db_path(&self) -> PathBuf {
        self.data_dir.join("cache").join("covers.db")
    }

    pub fn default_downloads_dir(&self) -> PathBuf {
        self.data_dir.join("downloads")
    }

    pub fn resolve_downloads_dir(&self, custom: Option<&str>) -> PathBuf {
        if let Some(raw) = custom
            && !raw.trim().is_empty()
        {
            return PathBuf::from(raw.trim());
        }
        self.default_downloads_dir()
    }

    pub fn export_playlists_to_file(path: &Path, playlists: &[Playlist]) -> Result<()> {
        write_json_atomic(path, &playlists).with_context(|| t!("err-playlist-write").to_string())
    }

    pub fn import_playlists_from_file(path: &Path) -> Result<Vec<Playlist>> {
        let content =
            fs::read_to_string(path).with_context(|| t!("err-playlist-read").to_string())?;
        let playlists: Vec<Playlist> =
            serde_json::from_str(&content).with_context(|| t!("err-playlist-parse").to_string())?;
        Ok(playlists)
    }

    /// Loads split data files (`settings.json`, `library.json`, `history.json`, `auth.json`),
    /// seamlessly migrating any legacy single-file `state.json` on first run. Unreadable or
    /// corrupt files are reported in [`LoadReport::issues`], with their bytes preserved as
    /// `<name>.corrupt-<unix_secs>` before defaults are substituted so later saves cannot destroy
    /// the original data. Stale quarantined `auth.json` backups are removed once auth is saved or
    /// cleared, since they may contain cookies.
    pub fn load_with_report(&self) -> LoadReport {
        let mut issues = Vec::new();
        let legacy = self.legacy_state_path();
        let marker = self.legacy_migration_marker_path();
        let mut legacy_data: Option<PersistedData> = None;
        let mut legacy_initial_ok: Option<bool> = None;

        if legacy.exists() {
            if marker.exists() {
                // Migration already completed fully; any leftover legacy file is stale.
                let _ = fs::remove_file(&legacy);
            } else {
                match read_file_string_retry(&legacy) {
                    Ok(raw) => match serde_json::from_str::<PersistedData>(&raw) {
                        Ok(data) => {
                            // Only migrate missing split files; existing valid split files are
                            // newer and must not be overwritten by an old legacy `state.json`.
                            // Mark completion only after every missing slice is persisted.
                            let mask = SaveMask {
                                settings: !self.settings_path().exists(),
                                library: !self.library_path().exists(),
                                history: !self.history_path().exists(),
                                auth: !self.auth_exists(),
                            };
                            let save_ok = mask.is_empty() || self.save_masked(&data, mask).is_ok();
                            // Finalize (write the marker and remove the legacy file) only after
                            // the split files have been loaded and any restored slices re-saved,
                            // so a failed restore cannot lose data that only existed in legacy.
                            legacy_initial_ok = Some(save_ok);
                            legacy_data = Some(data);
                        }
                        Err(_) => issues.push(quarantine_issue(&legacy, true)),
                    },
                    Err(err) if err.kind() == std::io::ErrorKind::InvalidData => {
                        issues.push(quarantine_issue(&legacy, true));
                    }
                    Err(err) if err.kind() != std::io::ErrorKind::NotFound => {
                        issues.push(unbacked_issue(&legacy));
                    }
                    Err(_) => {}
                }
            }
        }

        let mut failed = [false; 4];
        let mut settings: AppSettings =
            load_json_or_quarantine(&self.settings_path(), false, 0, &mut failed, &mut issues);
        let mut lib: LibraryFile =
            load_json_or_quarantine(&self.library_path(), false, 1, &mut failed, &mut issues);
        let mut history: Vec<Track> =
            load_json_or_quarantine(&self.history_path(), false, 2, &mut failed, &mut issues);
        let mut cookies = self.load_auth_or_quarantine(&mut failed, &mut issues);
        let mut restored = SaveMask::default();

        if let Some(legacy) = legacy_data {
            // If persisting a missing migrated slice failed (or the existing split file turned out
            // to be corrupt and was quarantined above), restore the legacy value in memory and
            // re-persist it so the next launch does not start empty.
            if !self.settings_path().exists() {
                settings = legacy.settings;
                restored.settings = true;
            }
            if !self.library_path().exists() {
                lib = LibraryFile {
                    favorites: legacy.favorites.as_ref().clone(),
                    playlists: legacy.playlists.as_ref().clone(),
                    downloads: legacy.downloads.as_ref().clone(),
                };
                restored.library = true;
            }
            if !self.history_path().exists() {
                history = legacy.history.as_ref().clone();
                restored.history = true;
            }
            if !self.auth_exists() && cookies.is_empty() {
                cookies = legacy.cookies;
                restored.auth = true;
            }
        }
        {
            let mut guard = self
                .load_failed
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            *guard = failed;
        }

        let data = PersistedData {
            settings,
            favorites: Arc::new(lib.favorites),
            playlists: Arc::new(lib.playlists),
            downloads: Arc::new(lib.downloads),
            history: Arc::new(history),
            cookies,
        };
        let restore_ok = if restored.is_empty() {
            true
        } else if let Err(err) = self.save_masked(&data, restored) {
            crate::logging::warn(format!(
                "Failed to persist restored legacy data; keeping legacy state.json for retry: {err}"
            ));
            false
        } else {
            true
        };
        if let Some(initial_ok) = legacy_initial_ok {
            let complete = if restored.is_empty() {
                initial_ok
            } else {
                restore_ok
            };
            // Never finalize/delete the legacy file while any split slice failed to load (or
            // could not be quarantined): the legacy file may be the only copy of that data.
            let any_failed = failed.iter().any(|failed_slice| *failed_slice);
            if complete && !any_failed {
                let _ = fs::write(&marker, b"1");
                let _ = fs::remove_file(&legacy);
            }
        }

        LoadReport { data, issues }
    }

    /// Atomically persists only the files flagged in `mask`, minimizing SSD writes.
    pub fn save_masked(&self, data: &PersistedData, mask: SaveMask) -> Result<()> {
        if mask.is_empty() {
            return Ok(());
        }
        let mut written = self
            .write_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let next_seq = |idx: usize, active: bool| -> u64 {
            if active {
                written[idx].wrapping_add(1).max(1)
            } else {
                written[idx]
            }
        };
        let s = next_seq(0, mask.settings);
        let l = next_seq(1, mask.library);
        let h = next_seq(2, mask.history);
        let a = next_seq(3, mask.auth);
        self.write_marked_locked(
            &mut written,
            mask.settings.then_some((&data.settings, s)),
            mask.library.then_some((
                data.favorites.as_slice(),
                data.playlists.as_slice(),
                data.downloads.as_slice(),
                l,
            )),
            mask.history.then_some((data.history.as_slice(), h)),
            mask.auth.then_some((&data.cookies, a)),
        )
    }

    /// Synchronously persists masked slices tagged with `seq`, advancing per-slice sequence fences
    /// so older background `save_patch_seq` tasks cannot clobber this write.
    pub fn save_masked_seq(&self, data: &PersistedData, mask: SaveMask, seq: u64) -> Result<()> {
        if mask.is_empty() {
            return Ok(());
        }
        let mut written = self
            .write_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.write_marked_locked(
            &mut written,
            mask.settings.then_some((&data.settings, seq)),
            mask.library.then_some((
                data.favorites.as_slice(),
                data.playlists.as_slice(),
                data.downloads.as_slice(),
                seq,
            )),
            mask.history.then_some((data.history.as_slice(), seq)),
            mask.auth.then_some((&data.cookies, seq)),
        )
    }

    /// Atomically persists only non-stale slices in `patch` whose sequence exceeds the last commit.
    pub fn save_patch_seq(&self, patch: &SavePatch, seqs: [u64; 4]) -> Result<()> {
        if patch.is_empty() {
            return Ok(());
        }
        let mut written = self
            .write_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let s = patch
            .settings
            .as_ref()
            .filter(|_| seqs[0] > written[0])
            .map(|s| (s, seqs[0]));
        let l = patch
            .library
            .as_ref()
            .filter(|_| seqs[1] > written[1])
            .map(|(f, p, d)| (f.as_slice(), p.as_slice(), d.as_slice(), seqs[1]));
        let h = patch
            .history
            .as_deref()
            .filter(|_| seqs[2] > written[2])
            .map(|h| (h.as_slice(), seqs[2]));
        let a = patch
            .auth
            .as_ref()
            .filter(|_| seqs[3] > written[3])
            .map(|a| (a, seqs[3]));
        if s.is_none() && l.is_none() && h.is_none() && a.is_none() {
            return Ok(());
        }
        self.write_marked_locked(&mut written, s, l, h, a)
    }

    /// Writes each selected slice and advances its fence as soon as that slice succeeds, so a
    /// partial failure cannot let a queued older save overwrite slices that were already updated.
    fn write_marked_locked(
        &self,
        written: &mut [u64; 4],
        settings: Option<(&AppSettings, u64)>,
        library: Option<LibrarySlice<'_>>,
        history: Option<(&[Track], u64)>,
        auth: Option<(&HashMap<String, String>, u64)>,
    ) -> Result<()> {
        fs::create_dir_all(&self.data_dir).context("Failed to ensure data dir")?;
        let mut io_err: Option<Error> = None;
        let mut refused = [false; 4];
        let load_failed = *self
            .load_failed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((settings, seq)) = settings {
            if load_failed[0] {
                refused[0] = true;
            } else {
                match write_json_atomic(&self.settings_path(), settings) {
                    Ok(()) => written[0] = written[0].max(seq),
                    Err(err) => {
                        io_err.get_or_insert(err);
                    }
                }
            }
        }
        if let Some((favorites, playlists, downloads, seq)) = library {
            if load_failed[1] {
                refused[1] = true;
            } else {
                match write_json_atomic(
                    &self.library_path(),
                    &LibraryFileRef {
                        favorites,
                        playlists,
                        downloads,
                    },
                ) {
                    Ok(()) => written[1] = written[1].max(seq),
                    Err(err) => {
                        io_err.get_or_insert(err);
                    }
                }
            }
        }
        if let Some((history, seq)) = history {
            if load_failed[2] {
                refused[2] = true;
            } else {
                match write_json_atomic(&self.history_path(), history) {
                    Ok(()) => written[2] = written[2].max(seq),
                    Err(err) => {
                        io_err.get_or_insert(err);
                    }
                }
            }
        }
        if let Some((cookies, seq)) = auth {
            if load_failed[3] {
                refused[3] = true;
            } else {
                match self.write_auth_file(cookies) {
                    Ok(()) => written[3] = written[3].max(seq),
                    Err(err) => {
                        io_err.get_or_insert(err);
                    }
                }
            }
        }
        if let Some(err) = io_err {
            return Err(err);
        }
        if refused.iter().any(|&r| r) {
            let names: Vec<&str> = SLICE_FILE_NAMES
                .iter()
                .zip(refused)
                .filter_map(|(name, refused)| refused.then_some(*name))
                .collect();
            return Err(Error::new(SliceSaveRefused {
                message: format!(
                    "Refusing to overwrite {} because it failed to load at startup",
                    names.join(", ")
                ),
            }));
        }
        Ok(())
    }

    fn write_auth_file(&self, cookies: &HashMap<String, String>) -> Result<()> {
        let auth_path = self.auth_path();
        if cookies.is_empty() {
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            if let Err(err) = auth_keyring::delete(&self.data_dir) {
                // The OS keyring still holds the signed-out credentials. Shadow them with an
                // empty private fallback file so the next launch stays logged out instead of
                // silently resurrecting the stale keyring secret.
                self.warn_keyring_fallback(&err);
                let payload = encode_auth_payload(cookies)?;
                write_bytes_atomic_inner(&auth_path, &payload, true)?;
                self.remove_undecryptable_auth_backups();
                self.remove_auth_quarantine_backups();
                return Ok(());
            }
            // Credentials written by another Windows user/machine cannot be decrypted here; keep
            // the file (and its backups) untouched so moving the drive back still works.
            #[cfg(windows)]
            match read_file_bytes_retry(&auth_path) {
                Ok(existing)
                    if matches!(
                        decode_auth_payload(&existing),
                        Err(AuthDecodeError::DecryptFailed)
                    ) =>
                {
                    // Still drop quarantine copies so an explicit sign-out does not leave stale
                    // cookie copies behind.
                    self.remove_auth_quarantine_backups();
                    return Ok(());
                }
                // A read error other than "missing" leaves us unable to decide safely, so keep
                // the file rather than risk deleting credentials we cannot see.
                Err(err) if err.kind() != std::io::ErrorKind::NotFound => {
                    self.remove_auth_quarantine_backups();
                    return Ok(());
                }
                _ => {}
            }
            // If the keyring is empty but a stale private fallback file cannot be removed, shadow
            // it with an empty payload so the next launch does not resurrect the signed-out
            // session from the leftover file.
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            if let Err(err) = remove_file_if_exists(&auth_path) {
                self.warn_keyring_fallback(&format!(
                    "could not remove private fallback auth file: {err}"
                ));
                let payload = encode_auth_payload(cookies)?;
                write_bytes_atomic_inner(&auth_path, &payload, true)?;
            }
            #[cfg(not(any(target_os = "linux", target_os = "macos")))]
            remove_file_if_exists(&auth_path).context("Failed to remove auth file")?;
            self.remove_undecryptable_auth_backups();
        } else {
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            self.write_auth_payload_keyring(cookies)?;
            #[cfg(not(any(target_os = "linux", target_os = "macos")))]
            self.write_auth_payload(cookies)?;
        }
        self.remove_auth_quarantine_backups();
        Ok(())
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn write_auth_payload_keyring(&self, cookies: &HashMap<String, String>) -> Result<()> {
        match self.store_auth_in_keyring(cookies) {
            Ok(()) => {
                if let Err(err) = remove_file_if_exists(&self.auth_path()) {
                    self.warn_keyring_fallback(&format!(
                        "could not remove private fallback auth file: {err}"
                    ));
                    let payload = encode_auth_payload(cookies)?;
                    write_bytes_atomic_inner(&self.auth_path(), &payload, true)?;
                }
                Ok(())
            }
            Err(err) => {
                self.warn_keyring_fallback(&err);
                let _ = auth_keyring::delete(&self.data_dir);
                let payload = encode_auth_payload(cookies)?;
                write_bytes_atomic_inner(&self.auth_path(), &payload, true)
            }
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn store_auth_in_keyring(
        &self,
        cookies: &HashMap<String, String>,
    ) -> std::result::Result<(), String> {
        let json = serde_json::to_string(cookies).map_err(|err| err.to_string())?;
        auth_keyring::write(&self.data_dir, &json)
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn warn_keyring_fallback(&self, err: &str) {
        if !self.keyring_warned.swap(true, Ordering::Relaxed) {
            crate::logging::warn(format!(
                "OS keyring unavailable; using 0600 fallback auth file: {err}"
            ));
        }
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    fn write_auth_payload(&self, cookies: &HashMap<String, String>) -> Result<()> {
        // If the current `auth.json` cannot be decrypted on this machine/user (e.g. copied from
        // another Windows account), keep a copy before a new login overwrites it.
        #[cfg(windows)]
        self.preserve_undecryptable_auth()?;
        let payload = encode_auth_payload(cookies)?;
        write_bytes_atomic_inner(&self.auth_path(), &payload, true)
    }

    #[cfg(windows)]
    fn preserve_undecryptable_auth(&self) -> Result<()> {
        if self.auth_preserve_checked.load(Ordering::Relaxed) {
            return Ok(());
        }
        let auth_path = self.auth_path();
        let existing = match read_file_bytes_retry(&auth_path) {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                self.auth_preserve_checked.store(true, Ordering::Relaxed);
                return Ok(());
            }
            // Cannot read for an unknown reason: abort the overwrite instead of destroying a file
            // we may be unable to back up.
            Err(err) => {
                return Err(err).context("Failed to read existing auth file before overwrite");
            }
        };
        let needs_backup = matches!(
            decode_auth_payload(&existing),
            Err(AuthDecodeError::DecryptFailed)
        );
        if !needs_backup {
            self.auth_preserve_checked.store(true, Ordering::Relaxed);
            return Ok(());
        }
        let stamp = now_unix_secs();
        let mut backup = self
            .data_dir
            .join(format!("auth.json.undecryptable-{stamp}"));
        let mut suffix = 1u32;
        while backup.exists() {
            backup = self
                .data_dir
                .join(format!("auth.json.undecryptable-{stamp}-{suffix}"));
            suffix += 1;
        }
        // Only mark the guard satisfied once the backup actually exists; otherwise the overwrite
        // below would discard the only copy of those credentials.
        copy_file_with_mode(&auth_path, &backup, true)
            .context("Failed to back up undecryptable auth file before overwrite")?;
        self.auth_preserve_checked.store(true, Ordering::Relaxed);
        Ok(())
    }

    fn remove_undecryptable_auth_backups(&self) {
        let Ok(entries) = fs::read_dir(&self.data_dir) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if !name.starts_with("auth.json.undecryptable-") {
                continue;
            }
            if entry.file_type().is_ok_and(|kind| kind.is_file()) {
                let _ = fs::remove_file(entry.path());
            }
        }
    }

    fn load_auth_or_quarantine(
        &self,
        failed: &mut [bool; 4],
        issues: &mut Vec<LoadIssue>,
    ) -> HashMap<String, String> {
        let path = self.auth_path();
        let quarantine = |failed: &mut [bool; 4], issues: &mut Vec<LoadIssue>| {
            let issue = quarantine_issue(&path, true);
            if matches!(issue.kind, LoadIssueKind::Corrupt { backup_path: None }) {
                // Never let a later save overwrite credentials we could not back up.
                failed[3] = true;
            }
            issues.push(issue);
        };
        match read_file_bytes_retry(&path) {
            Ok(bytes) => match decode_auth_payload(&bytes) {
                Ok((cookies, needs_migration)) => {
                    #[cfg(windows)]
                    if needs_migration && !cookies.is_empty() {
                        // Best-effort upgrade of legacy plaintext auth to DPAPI; retried next
                        // launch on failure while keeping the loaded session usable.
                        let _ = self.write_auth_payload(&cookies);
                    }
                    #[cfg(not(windows))]
                    let _ = needs_migration;
                    #[cfg(any(target_os = "linux", target_os = "macos"))]
                    if !cookies.is_empty() {
                        // Move legacy plaintext or private fallback auth into the OS keyring.
                        if let Err(err) = self.store_auth_in_keyring(&cookies) {
                            self.warn_keyring_fallback(&err);
                            issues.push(LoadIssue {
                                file_name: issue_file_name(&path),
                                kind: LoadIssueKind::AuthKeyringUnavailable,
                            });
                        } else if let Err(err) = remove_file_if_exists(&path) {
                            crate::logging::warn(format!(
                                "Stored credentials in OS keyring but could not remove fallback '{}': {err}",
                                path.display()
                            ));
                        }
                    }
                    if !cookies.is_empty() {
                        // Active credentials decoded cleanly; stale backups of previously
                        // undecryptable auth are no longer needed.
                        self.remove_undecryptable_auth_backups();
                    }
                    cookies
                }
                Err(AuthDecodeError::Corrupt) => {
                    quarantine(failed, issues);
                    HashMap::new()
                }
                #[cfg(windows)]
                Err(AuthDecodeError::DecryptFailed) => {
                    // Do not quarantine or delete `auth.json` — portable drives moved back to the
                    // original PC/user can still decrypt these credentials cleanly.
                    issues.push(LoadIssue {
                        file_name: issue_file_name(&path),
                        kind: LoadIssueKind::AuthDecryptFailed,
                    });
                    HashMap::new()
                }
            },
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                #[cfg(any(target_os = "linux", target_os = "macos"))]
                {
                    match auth_keyring::read(&self.data_dir) {
                        auth_keyring::Read::Found(secret) => {
                            match serde_json::from_str::<HashMap<String, String>>(&secret) {
                                Ok(cookies) => {
                                    if !cookies.is_empty() {
                                        self.remove_undecryptable_auth_backups();
                                    }
                                    cookies
                                }
                                Err(_) => {
                                    crate::logging::warn(
                                        "Saved credentials in OS keyring could not be decoded",
                                    );
                                    issues.push(LoadIssue {
                                        file_name: issue_file_name(&path),
                                        kind: LoadIssueKind::AuthKeyringCorrupt,
                                    });
                                    HashMap::new()
                                }
                            }
                        }
                        auth_keyring::Read::Missing => HashMap::new(),
                        auth_keyring::Read::Unavailable => {
                            issues.push(LoadIssue {
                                file_name: issue_file_name(&path),
                                kind: LoadIssueKind::AuthKeyringUnavailable,
                            });
                            HashMap::new()
                        }
                    }
                }
                #[cfg(not(any(target_os = "linux", target_os = "macos")))]
                HashMap::new()
            }
            Err(err) if err.kind() == std::io::ErrorKind::InvalidData => {
                quarantine(failed, issues);
                HashMap::new()
            }
            Err(_) => {
                failed[3] = true;
                issues.push(unbacked_issue(&path));
                HashMap::new()
            }
        }
    }

    /// Removes quarantined copies of `auth.json` (which may contain cookies) after the active
    /// auth state is saved or cleared, so sign-out and re-login do not leave stale credentials.
    fn remove_auth_quarantine_backups(&self) {
        let Ok(entries) = fs::read_dir(&self.data_dir) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let file_name = name.to_string_lossy();
            // Legacy `state.json` also carried plaintext cookies, so its quarantine copies are
            // credential-bearing too and must be cleaned alongside `auth.json` quarantine files.
            if !(file_name.starts_with("auth.json.corrupt-")
                || file_name.starts_with("state.json.corrupt-"))
            {
                continue;
            }
            if entry.file_type().is_ok_and(|kind| kind.is_file()) {
                let _ = fs::remove_file(entry.path());
            }
        }
    }

    /// Removes legacy disk audio & loose thumbnail cache folders from older versions
    /// (playback streams in memory with zero audio disk cache; covers live in `cache/covers.db`).
    pub fn cleanup_legacy_caches(&self) {
        for sub in ["covers", "audio"] {
            let legacy = self.data_dir.join("cache").join(sub);
            if legacy.exists() {
                let _ = fs::remove_dir_all(&legacy);
            }
        }
    }
}

fn remove_file_if_exists(path: &Path) -> std::io::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

pub(crate) fn commit_temp_file(tmp: &Path, dest: &Path) -> std::io::Result<()> {
    match fs::rename(tmp, dest) {
        Ok(()) => Ok(()),
        Err(err) => {
            if dest.exists() {
                let bak = dest.with_file_name(format!(
                    "{}.bak.{}",
                    dest.file_name().and_then(|n| n.to_str()).unwrap_or("file"),
                    std::process::id()
                ));
                if fs::rename(dest, &bak).is_ok() {
                    match fs::rename(tmp, dest) {
                        Ok(()) => {
                            let _ = fs::remove_file(&bak);
                            return Ok(());
                        }
                        Err(err2) => {
                            let _ = fs::rename(&bak, dest);
                            let _ = fs::remove_file(tmp);
                            return Err(err2);
                        }
                    }
                }
            }
            let _ = fs::remove_file(tmp);
            Err(err)
        }
    }
}

/// Restores a primary file from a leftover `<name>.bak.<pid>` when the primary is missing, which
/// covers a crash/power loss between the backup rename and the temp-file rename in
/// [`commit_temp_file`].
fn recover_bak_file(path: &Path) -> bool {
    if path.exists() {
        return false;
    }
    let (Some(parent), Some(file_name)) = (path.parent(), path.file_name()) else {
        return false;
    };
    let prefix = format!("{}.bak.", file_name.to_string_lossy());
    let Ok(entries) = fs::read_dir(parent) else {
        return false;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if !name.to_string_lossy().starts_with(&prefix) {
            continue;
        }
        if entry.file_type().is_ok_and(|kind| kind.is_file())
            && fs::rename(entry.path(), path).is_ok()
        {
            return true;
        }
    }
    false
}

fn write_json_atomic<T: Serialize + ?Sized>(path: &Path, value: &T) -> Result<()> {
    write_json_atomic_inner(path, value, false)
}

/// Retries transient read errors (e.g., Windows AV scanner locks) briefly before giving up.
fn read_file_bytes_retry(path: &Path) -> std::io::Result<Vec<u8>> {
    if !path.exists() {
        let _ = recover_bak_file(path);
    }
    let mut attempt = 0u8;
    loop {
        match fs::read(path) {
            Ok(raw) => return Ok(raw),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound || attempt >= 2 => {
                return Err(err);
            }
            Err(_) => {
                attempt += 1;
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
        }
    }
}

fn read_file_string_retry(path: &Path) -> std::io::Result<String> {
    let raw = read_file_bytes_retry(path)?;
    String::from_utf8(raw).map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))
}

fn issue_file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

fn unbacked_issue(path: &Path) -> LoadIssue {
    LoadIssue {
        file_name: issue_file_name(path),
        kind: LoadIssueKind::Corrupt { backup_path: None },
    }
}

fn copy_file_with_mode(src: &Path, dst: &Path, private: bool) -> std::io::Result<()> {
    #[cfg(not(unix))]
    let _ = private;
    let result = {
        #[cfg(unix)]
        if private {
            use std::os::unix::fs::OpenOptionsExt;
            (|| {
                let mut reader = fs::File::open(src)?;
                let mut writer = fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(dst)?;
                std::io::copy(&mut reader, &mut writer)?;
                Ok(())
            })()
        } else {
            fs::copy(src, dst).map(|_| ())
        }
        #[cfg(not(unix))]
        fs::copy(src, dst).map(|_| ())
    };
    if result.is_err() {
        let _ = fs::remove_file(dst);
    }
    result
}

/// Moves or copies a corrupt data file aside so a subsequent default save cannot overwrite it.
fn quarantine_corrupt_file(path: &Path, private: bool) -> Option<PathBuf> {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "data.json".to_string());
    let stamp = now_unix_secs();
    let mut backup = path.with_file_name(format!("{name}.corrupt-{stamp}"));
    let mut suffix = 1u32;
    while backup.exists() {
        backup = path.with_file_name(format!("{name}.corrupt-{stamp}-{suffix}"));
        suffix += 1;
    }
    if fs::rename(path, &backup).is_ok() {
        return Some(backup);
    }
    if copy_file_with_mode(path, &backup, private).is_ok() {
        let _ = fs::remove_file(path);
        return Some(backup);
    }
    None
}

fn quarantine_issue(path: &Path, private: bool) -> LoadIssue {
    LoadIssue {
        file_name: issue_file_name(path),
        kind: LoadIssueKind::Corrupt {
            backup_path: quarantine_corrupt_file(path, private),
        },
    }
}

fn load_json_or_quarantine<T>(
    path: &Path,
    private: bool,
    slice: usize,
    failed: &mut [bool; 4],
    issues: &mut Vec<LoadIssue>,
) -> T
where
    T: DeserializeOwned + Default,
{
    let quarantine = |failed: &mut [bool; 4], issues: &mut Vec<LoadIssue>| {
        let issue = quarantine_issue(path, private);
        if matches!(issue.kind, LoadIssueKind::Corrupt { backup_path: None }) {
            // Could not preserve the original bytes; never let defaults overwrite them.
            failed[slice] = true;
        }
        issues.push(issue);
    };
    match read_file_string_retry(path) {
        Ok(raw) => match serde_json::from_str::<T>(&raw) {
            Ok(value) => value,
            Err(_) => {
                quarantine(failed, issues);
                T::default()
            }
        },
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => T::default(),
        // Invalid UTF-8 proves file corruption; quarantine it. Other I/O errors (e.g. AV lock /
        // permission denied) should report an issue without renaming away a potentially healthy
        // file, and block later writes so defaults cannot destroy it.
        Err(err) if err.kind() == std::io::ErrorKind::InvalidData => {
            quarantine(failed, issues);
            T::default()
        }
        Err(_) => {
            failed[slice] = true;
            issues.push(unbacked_issue(path));
            T::default()
        }
    }
}

#[cfg(all(not(test), any(target_os = "linux", target_os = "macos")))]
mod auth_keyring {
    use keyring::{Entry, Error as KeyringError};
    use std::path::Path;

    const SERVICE: &str = "blm-rs";
    const ACCOUNT: &str = "auth";

    pub enum Read {
        Found(String),
        Missing,
        Unavailable,
    }

    /// Derives a stable per-profile keyring account from the data directory so portable and
    /// installed copies never share or overwrite each other's Bilibili credentials.
    fn account(data_dir: &Path) -> String {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for byte in data_dir.to_string_lossy().as_bytes() {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        format!("{ACCOUNT}-{hash:016x}")
    }

    fn entry(data_dir: &Path) -> Result<Entry, String> {
        Entry::new(SERVICE, &account(data_dir)).map_err(|err| err.to_string())
    }

    pub fn read(data_dir: &Path) -> Read {
        let entry = match entry(data_dir) {
            Ok(entry) => entry,
            Err(_) => return Read::Unavailable,
        };
        match entry.get_password() {
            Ok(secret) => Read::Found(secret),
            Err(KeyringError::NoEntry) => Read::Missing,
            Err(_) => Read::Unavailable,
        }
    }

    pub fn write(data_dir: &Path, secret: &str) -> Result<(), String> {
        entry(data_dir)?
            .set_password(secret)
            .map_err(|err| err.to_string())
    }

    pub fn delete(data_dir: &Path) -> Result<(), String> {
        match entry(data_dir)?.delete_credential() {
            Ok(()) | Err(KeyringError::NoEntry) => Ok(()),
            Err(err) => Err(err.to_string()),
        }
    }
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod auth_keyring {
    use std::collections::{HashMap, HashSet};
    use std::path::Path;
    use std::sync::{LazyLock, Mutex};

    static STORE: LazyLock<Mutex<HashMap<String, String>>> =
        LazyLock::new(|| Mutex::new(HashMap::new()));
    static UNAVAILABLE: LazyLock<Mutex<HashSet<String>>> =
        LazyLock::new(|| Mutex::new(HashSet::new()));

    pub enum Read {
        Found(String),
        Missing,
        Unavailable,
    }

    fn key(data_dir: &Path) -> String {
        data_dir.to_string_lossy().into_owned()
    }

    fn is_unavailable(data_dir: &Path) -> bool {
        UNAVAILABLE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(&key(data_dir))
    }

    pub fn set_unavailable(data_dir: &Path, unavailable: bool) {
        let mut guard = UNAVAILABLE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if unavailable {
            guard.insert(key(data_dir));
        } else {
            guard.remove(&key(data_dir));
        }
    }

    pub fn read(data_dir: &Path) -> Read {
        if is_unavailable(data_dir) {
            return Read::Unavailable;
        }
        match STORE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&key(data_dir))
        {
            Some(secret) => Read::Found(secret.clone()),
            None => Read::Missing,
        }
    }

    pub fn write(data_dir: &Path, secret: &str) -> Result<(), String> {
        if is_unavailable(data_dir) {
            return Err("test keyring unavailable".to_string());
        }
        STORE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(key(data_dir), secret.to_string());
        Ok(())
    }

    pub fn delete(data_dir: &Path) -> Result<(), String> {
        if is_unavailable(data_dir) {
            return Err("test keyring unavailable".to_string());
        }
        STORE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&key(data_dir));
        Ok(())
    }
}

#[cfg(windows)]
const AUTH_DPAPI_MAGIC: &[u8] = b"BLMRS-AUTH-DPAPI-V1\n";
#[cfg(windows)]
const AUTH_DPAPI_ENTROPY: &[u8] = b"blm-rs/auth.json/v1";

/// Encodes auth cookies for the private file fallback. On Windows, cookies are encrypted with
/// user-scoped DPAPI; on macOS/Linux the OS keyring is primary and this JSON file is only written
/// when the keyring is unavailable (with `0600` permissions).
fn encode_auth_payload(cookies: &HashMap<String, String>) -> Result<Vec<u8>> {
    let json = serde_json::to_string(cookies).context("Failed to serialize JSON")?;
    #[cfg(windows)]
    {
        use windows_dpapi::{Scope, encrypt_data};
        let ciphertext = encrypt_data(json.as_bytes(), Scope::User, Some(AUTH_DPAPI_ENTROPY))
            .context("Failed to encrypt auth credentials")?;
        let mut payload = Vec::with_capacity(AUTH_DPAPI_MAGIC.len() + ciphertext.len());
        payload.extend_from_slice(AUTH_DPAPI_MAGIC);
        payload.extend_from_slice(&ciphertext);
        Ok(payload)
    }
    #[cfg(not(windows))]
    {
        Ok(json.into_bytes())
    }
}

enum AuthDecodeError {
    Corrupt,
    #[cfg(windows)]
    DecryptFailed,
}

/// Decodes auth payload bytes. Returns the cookies plus whether the payload is legacy plaintext
/// that should be migrated to the encrypted format.
fn decode_auth_payload(
    bytes: &[u8],
) -> std::result::Result<(HashMap<String, String>, bool), AuthDecodeError> {
    #[cfg(windows)]
    {
        use windows_dpapi::{Scope, decrypt_data};
        if let Some(ciphertext) = bytes.strip_prefix(AUTH_DPAPI_MAGIC) {
            let plain = decrypt_data(ciphertext, Scope::User, Some(AUTH_DPAPI_ENTROPY))
                .map_err(|_| AuthDecodeError::DecryptFailed)?;
            let cookies = serde_json::from_slice(&plain).map_err(|_| AuthDecodeError::Corrupt)?;
            return Ok((cookies, false));
        }
        let cookies = serde_json::from_slice(bytes).map_err(|_| AuthDecodeError::Corrupt)?;
        Ok((cookies, true))
    }
    #[cfg(not(windows))]
    {
        let cookies = serde_json::from_slice(bytes).map_err(|_| AuthDecodeError::Corrupt)?;
        Ok((cookies, false))
    }
}

fn write_json_atomic_inner<T: Serialize + ?Sized>(
    path: &Path,
    value: &T,
    private: bool,
) -> Result<()> {
    // Stream the JSON straight into the temp file instead of building a full in-memory String
    // first; large libraries/history then cost roughly half the transient memory.
    static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("data.json");
    let tmp = path.with_file_name(format!("{name}.{}.{seq}.tmp", std::process::id()));
    let write_result = (|| -> Result<()> {
        use std::io::Write as _;
        let file = open_temp_file(&tmp, private).context("Failed to write temp file")?;
        let mut writer = std::io::BufWriter::new(file);
        serde_json::to_writer(&mut writer, value).context("Failed to serialize JSON")?;
        writer.flush().context("Failed to flush temp file")?;
        writer
            .get_ref()
            .sync_all()
            .context("Failed to sync temp file")?;
        Ok(())
    })();
    if let Err(err) = write_result {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    commit_temp_file(&tmp, path).context("Failed to commit file")?;
    #[cfg(unix)]
    if let Some(parent) = path.parent()
        && let Ok(dir) = fs::File::open(parent)
    {
        let _ = dir.sync_all();
    }
    Ok(())
}

fn open_temp_file(path: &Path, private: bool) -> std::io::Result<fs::File> {
    #[cfg(not(unix))]
    let _ = private;
    #[cfg(unix)]
    let opts = {
        use std::os::unix::fs::OpenOptionsExt;
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create_new(true);
        if private {
            opts.mode(0o600);
        }
        opts
    };
    #[cfg(not(unix))]
    let opts = {
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create_new(true);
        opts
    };
    opts.open(path)
}

fn write_bytes_atomic_inner(path: &Path, bytes: &[u8], private: bool) -> Result<()> {
    #[cfg(not(unix))]
    let _ = private;
    static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("data.json");
    let tmp = path.with_file_name(format!("{name}.{}.{seq}.tmp", std::process::id()));
    if let Err(err) = write_temp_synced(&tmp, bytes, private) {
        let _ = fs::remove_file(&tmp);
        return Err(err).context("Failed to write temp file");
    }
    commit_temp_file(&tmp, path).context("Failed to commit file")?;
    #[cfg(unix)]
    if let Some(parent) = path.parent()
        && let Ok(dir) = fs::File::open(parent)
    {
        let _ = dir.sync_all();
    }
    Ok(())
}

fn write_temp_synced(path: &Path, bytes: &[u8], private: bool) -> std::io::Result<()> {
    use std::io::Write;
    let mut file = open_temp_file(path, private)?;
    // `write_all` keeps the file open; close it before rename and force durability.
    file.write_all(bytes)?;
    file.sync_all()
}

/// Deletes leftover `<name>.<pid>.<seq>.tmp` atomic-write scratch files from a previous crashed
/// run. Matching the exact scratch pattern and requiring a minimum age keeps this from touching
/// unrelated user files or a rare second instance's in-flight temp file.
fn clean_stale_temp_files(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let now = std::time::SystemTime::now();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let Some(stem) = name.strip_suffix(".tmp") else {
            continue;
        };
        // Our temp names end with two numeric dot-segments: `.<pid>.<seq>`.
        let mut parts = stem.rsplitn(3, '.');
        let seq_ok = parts
            .next()
            .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()));
        let pid_ok = parts
            .next()
            .is_some_and(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()));
        if !(seq_ok && pid_ok) {
            continue;
        }
        // Never delete a temp file that may still be mid-write (e.g. another instance that failed
        // to acquire the single-instance lock).
        let is_fresh = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| now.duration_since(t).ok())
            .is_some_and(|age| age < std::time::Duration::from_secs(300));
        if is_fresh {
            continue;
        }
        let _ = fs::remove_file(&path);
    }
}

fn resolve_default_data_dir() -> Result<PathBuf> {
    let portable_root = resolve_portable_root();
    let standard_dir = resolve_standard_data_dir();
    let data_dir = select_data_dir(portable_root.as_deref(), standard_dir);
    fs::create_dir_all(&data_dir).context("Failed to create data dir")?;
    // Keep the data directory private for local user data and the 0600 fallback auth file used
    // when the OS keyring is unavailable.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&data_dir, fs::Permissions::from_mode(0o700));
    }
    Ok(data_dir)
}

fn resolve_portable_root() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let exe_dir = exe.parent()?;

    // On macOS app bundles (`.../blm-rs.app/Contents/MacOS/blm-rs`), place portable data
    // right beside the `.app` bundle instead of deep inside `Contents/MacOS/`.
    #[cfg(target_os = "macos")]
    {
        if exe_dir.file_name().and_then(|n| n.to_str()) == Some("MacOS")
            && let Some(contents) = exe_dir.parent()
            && contents.file_name().and_then(|n| n.to_str()) == Some("Contents")
            && let Some(app_bundle) = contents.parent()
            && let Some(app_parent) = app_bundle.parent()
        {
            return Some(app_parent.join("blm-data"));
        }
    }

    Some(exe_dir.join("blm-data"))
}

fn resolve_standard_data_dir() -> PathBuf {
    if let Some(base) = BaseDirs::new() {
        base.data_local_dir().join("blm-rs")
    } else {
        PathBuf::from("blm-data")
    }
}

fn has_portable_marker(portable_root: &Path) -> bool {
    if portable_root.is_dir() {
        return true;
    }
    portable_root
        .parent()
        .is_some_and(|dir| dir.join(".portable").exists() || dir.join("portable").exists())
}

fn select_data_dir(portable_root: Option<&Path>, standard_dir: PathBuf) -> PathBuf {
    if let Some(root) = portable_root
        && has_portable_marker(root)
        && is_dir_writable(root)
    {
        return root.to_path_buf();
    }
    standard_dir
}

fn is_dir_writable(dir: &Path) -> bool {
    if fs::create_dir_all(dir).is_err() {
        return false;
    }
    let probe = dir.join(".blm_write_probe");
    if fs::write(&probe, b"ok").is_ok() {
        let _ = fs::remove_file(&probe);
        true
    } else {
        false
    }
}

#[must_use]
pub fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Builds a cross-platform safe download filename
/// (`<title> - <artist> [<bvid>].<ext>`), stripping illegal Windows/macOS/Linux path characters
/// and capping the stem by UTF-8 byte budget so the final component (including the BV suffix and
/// the temporary `.part` suffix) stays within the 255-byte filesystem limit.
#[must_use]
pub fn sanitize_download_filename(
    title: &str,
    artist: &str,
    fallback_id: &str,
    ext: &str,
) -> String {
    let clean_part = |s: &str| -> String {
        let mut out = String::with_capacity(s.len());
        let mut prev_space = false;
        for ch in s.chars() {
            let illegal = matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
                || ch.is_control();
            if illegal || ch.is_whitespace() {
                if !prev_space {
                    out.push(' ');
                    prev_space = true;
                }
            } else {
                out.push(ch);
                prev_space = false;
            }
        }
        out.trim()
            .trim_matches(|c: char| c == '.' || c == ' ')
            .to_string()
    };

    let t = clean_part(title);
    let a = clean_part(artist);
    let id = clean_part(fallback_id);
    let has_name = !t.is_empty() || !a.is_empty();
    let mut core = match (t.is_empty(), a.is_empty()) {
        (false, false) => format!("{t} - {a}"),
        (false, true) => t,
        (true, false) => a,
        (true, true) => id.clone(),
    };
    if core.is_empty() {
        core = "track".to_string();
    }
    let is_reserved_device = |name: &str| -> bool {
        let stem = name.split('.').next().unwrap_or(name);
        matches!(
            stem.to_ascii_uppercase().as_str(),
            "CON"
                | "PRN"
                | "AUX"
                | "NUL"
                | "COM1"
                | "COM2"
                | "COM3"
                | "COM4"
                | "COM5"
                | "COM6"
                | "COM7"
                | "COM8"
                | "COM9"
                | "LPT1"
                | "LPT2"
                | "LPT3"
                | "LPT4"
                | "LPT5"
                | "LPT6"
                | "LPT7"
                | "LPT8"
                | "LPT9"
        )
    };
    // Cap the id suffix too: a long fallback id must not push the final component past the
    // 255-byte filesystem limit after the stem is truncated.
    let suffix = if has_name && !id.is_empty() {
        let max_id_bytes = 48usize;
        let mut end = 0usize;
        for (idx, ch) in id.char_indices() {
            let next = idx + ch.len_utf8();
            if next > max_id_bytes {
                break;
            }
            end = next;
        }
        format!(" [{}]", &id[..end])
    } else {
        String::new()
    };
    let clean_ext: String = ext
        .trim_start_matches('.')
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(5)
        .collect();
    let clean_ext = if clean_ext.is_empty() {
        "dat"
    } else {
        clean_ext.as_str()
    };
    // Budget the stem in UTF-8 bytes, not chars: ext4/APFS limit a path component to 255 bytes
    // and the download path later appends `.part.<pid>.<seq>` (~26 bytes). Reserve headroom so
    // even long CJK/emoji titles cannot exceed the filesystem limit.
    let max_core_bytes = 255usize
        .saturating_sub(suffix.len())
        .saturating_sub(1 + clean_ext.len())
        .saturating_sub(32)
        .max(1);
    let truncate_core = |value: &str, limit_bytes: usize| -> String {
        let mut end = 0usize;
        for (idx, ch) in value.char_indices() {
            let next = idx + ch.len_utf8();
            if next > limit_bytes {
                break;
            }
            end = next;
        }
        let truncated = value[..end].trim().to_string();
        if truncated.is_empty() {
            // Guarantee a non-empty fallback on ASCII even when the budget is tiny.
            "track".chars().take(limit_bytes).collect()
        } else {
            truncated
        }
    };
    core = truncate_core(&core, max_core_bytes);
    if is_reserved_device(&core) {
        // Prefix an underscore so the first dot-separated segment (e.g. `CON` in `CON.txt`) can
        // never match a Windows reserved device name, even after truncation.
        core = truncate_core(&format!("_{core}"), max_core_bytes);
    }
    format!("{core}{suffix}.{clean_ext}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_clean_stale_temp_files_removes_only_tmp() {
        let dir = std::env::temp_dir().join(format!(
            "blm_tmp_clean_{}_{}",
            now_unix_secs(),
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        let tmp = dir.join("settings.json.1234.0.tmp");
        fs::write(&tmp, b"partial").unwrap();
        // Backdate it so the "still being written" age guard lets it be cleaned.
        let f = fs::OpenOptions::new().write(true).open(&tmp).unwrap();
        f.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(3600))
            .unwrap();
        let fresh_tmp = dir.join("library.json.9999.1.tmp");
        fs::write(&fresh_tmp, b"in-flight").unwrap();
        let keep = dir.join("settings.json");
        fs::write(&keep, b"{}").unwrap();

        clean_stale_temp_files(&dir);

        assert!(!tmp.exists(), "stale .tmp should be removed");
        assert!(fresh_tmp.exists(), "fresh .tmp must be left alone");
        assert!(keep.exists(), "real data must be kept");
        let _ = fs::remove_dir_all(&dir);
    }

    fn auth_persisted(storage: &AppStorage) -> bool {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            storage.auth_path().exists()
                || matches!(
                    auth_keyring::read(&storage.data_dir),
                    auth_keyring::Read::Found(_)
                )
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            storage.auth_path().exists()
        }
    }

    #[test]
    fn test_playlist_json_roundtrip() {
        let tmp = std::env::temp_dir().join("blm_rs_playlist_test.json");
        let playlists = vec![Playlist {
            id: "pl_1".to_string(),
            name: "测试歌单".to_string(),
            tracks: vec![Track {
                bvid: "BV1GJ411x7h7".to_string(),
                aid: 1,
                cid: 2,
                page: 1,
                title: "测试曲目".to_string(),
                raw_title: "【MV】测试曲目".to_string(),
                artist: "UP主".to_string(),
                artist_mid: 100,
                cover_url: "https://example.com/a.jpg".to_string(),
                duration_secs: 215,
                part_title: None,
            }],
            created_at: 1700000000,
            linked_fav_id: None,
        }];
        AppStorage::export_playlists_to_file(&tmp, &playlists).expect("export");
        let loaded = AppStorage::import_playlists_from_file(&tmp).expect("import");
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].name, "测试歌单");
        assert_eq!(loaded[0].tracks.len(), 1);
        assert_eq!(loaded[0].tracks[0].bvid, "BV1GJ411x7h7");
        let _ = fs::remove_file(&tmp);
    }

    #[test]
    fn test_split_storage_and_legacy_migration() {
        let dir = std::env::temp_dir().join(format!("blm_split_test_{}", now_unix_secs()));
        fs::create_dir_all(&dir).unwrap();
        let storage = AppStorage::for_dir(dir.clone());

        let mut legacy = PersistedData::default();
        legacy.settings.volume = 0.42;
        legacy
            .cookies
            .insert("SESSDATA".to_string(), "secret".to_string());
        Arc::make_mut(&mut legacy.playlists).push(Playlist {
            id: "p1".to_string(),
            name: "My List".to_string(),
            tracks: Vec::new(),
            created_at: 1,
            linked_fav_id: None,
        });
        fs::write(
            storage.legacy_state_path(),
            serde_json::to_string_pretty(&legacy).unwrap(),
        )
        .unwrap();

        let migrated = storage.load_with_report().data;
        assert!((migrated.settings.volume - 0.42).abs() < 1e-5);
        assert_eq!(migrated.playlists.len(), 1);
        assert_eq!(
            migrated.cookies.get("SESSDATA").map(String::as_str),
            Some("secret")
        );
        assert!(storage.settings_path().exists());
        assert!(storage.library_path().exists());
        assert!(auth_persisted(&storage));
        assert!(!storage.legacy_state_path().exists());

        // Clearing cookies removes stored credentials
        let mut logged_out = migrated;
        logged_out.cookies.clear();
        storage.save_masked(&logged_out, SaveMask::auth()).unwrap();
        assert!(!auth_persisted(&storage));
        assert!(!storage.auth_path().exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_auth_save_and_sign_out_remove_quarantine_backups() {
        let dir = std::env::temp_dir().join(format!("blm_auth_cleanup_test_{}", now_unix_secs()));
        fs::create_dir_all(&dir).unwrap();
        let storage = AppStorage::for_dir(dir.clone());
        let backup = dir.join("auth.json.corrupt-1700000000");
        fs::write(&backup, r#"{"SESSDATA":"stale"}"#).unwrap();

        let mut data = PersistedData::default();
        data.cookies
            .insert("SESSDATA".to_string(), "fresh".to_string());
        storage.save_masked(&data, SaveMask::auth()).unwrap();
        assert!(!backup.exists());
        assert!(auth_persisted(&storage));

        let backup = dir.join("auth.json.corrupt-1700000001");
        fs::write(&backup, "corrupt").unwrap();
        data.cookies.clear();
        storage.save_masked(&data, SaveMask::auth()).unwrap();
        assert!(!backup.exists());
        assert!(!auth_persisted(&storage));
        assert!(!storage.auth_path().exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_sanitize_download_filename() {
        assert_eq!(
            sanitize_download_filename("晴天 / Live: 2024?", "周杰伦*官方", "BV1xx", "m4a"),
            "晴天 Live 2024 - 周杰伦 官方 [BV1xx].m4a"
        );
        assert_eq!(
            sanitize_download_filename("...", "", "BV1GJ411x7h7", ".flac"),
            "BV1GJ411x7h7.flac"
        );
        assert_eq!(
            sanitize_download_filename("Song", "", "", "m4a"),
            "Song.m4a"
        );
        assert_eq!(
            sanitize_download_filename("Song", "", "BV1xx", "../../evil"),
            "Song [BV1xx].evil"
        );
        assert_eq!(
            sanitize_download_filename("Song", "", "BV1xx", "..."),
            "Song [BV1xx].dat"
        );
        let long = "长".repeat(150);
        let name = sanitize_download_filename(&long, "", "BV1GJ411x7h7", "m4a");
        assert_eq!(name.len(), 204 + " [BV1GJ411x7h7]".len() + ".m4a".len());
        assert!(name.len() <= 255 - 32);
        assert!(name.ends_with(" [BV1GJ411x7h7].m4a"));
    }

    #[test]
    fn test_download_filename_long_cjk_fits_byte_limit() {
        let title = "晴".repeat(120);
        let name = sanitize_download_filename(&title, "", "BV1GJ411x7h7", "m4a");
        assert!(name.len() <= 255 - 32);
        assert!(name.ends_with(" [BV1GJ411x7h7].m4a"));
    }

    #[test]
    fn test_recover_bak_file_restores_missing_primary() {
        let dir = std::env::temp_dir().join(format!(
            "blm_bak_recover_test_{}_{}",
            now_unix_secs(),
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        let dest = dir.join("settings.json");
        let bak = dir.join(format!("settings.json.bak.{}", std::process::id()));
        fs::write(&bak, br#"{"volume":0.3}"#).unwrap();
        assert!(recover_bak_file(&dest));
        assert_eq!(fs::read_to_string(&dest).unwrap(), r#"{"volume":0.3}"#);
        assert!(!bak.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_legacy_marker_removes_stale_state_and_keeps_split_files() {
        let dir = std::env::temp_dir().join(format!(
            "blm_legacy_marker_test_{}_{}",
            now_unix_secs(),
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        let storage = AppStorage::for_dir(dir.clone());
        let settings = AppSettings {
            volume: 0.25,
            ..AppSettings::default()
        };
        storage
            .save_masked(
                &PersistedData {
                    settings,
                    ..PersistedData::default()
                },
                SaveMask::settings(),
            )
            .unwrap();
        fs::write(storage.legacy_migration_marker_path(), b"1").unwrap();
        fs::write(storage.legacy_state_path(), b"stale legacy").unwrap();

        let loaded = storage.load_with_report();
        assert!(loaded.issues.is_empty());
        assert!((loaded.data.settings.volume - 0.25).abs() < 1e-5);
        assert!(!storage.legacy_state_path().exists());
    }

    #[test]
    fn test_save_sequence_fence_blocks_stale_patches() {
        let dir = std::env::temp_dir().join(format!(
            "blm_fence_test_{}_{}",
            now_unix_secs(),
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        let storage = AppStorage::for_dir(dir.clone());
        let mut data = PersistedData::default();
        data.settings.volume = 0.4;
        storage
            .save_masked_seq(&data, SaveMask::settings(), 10)
            .unwrap();
        assert_eq!(storage.fence_floor(), 10);

        let stale = SavePatch::settings(AppSettings {
            volume: 0.1,
            ..Default::default()
        });
        storage.save_patch_seq(&stale, [5, 0, 0, 0]).unwrap();
        assert!((storage.load_with_report().data.settings.volume - 0.4).abs() < 1e-5);
        assert_eq!(storage.fence_floor(), 10);

        data.settings.volume = 0.7;
        let fresh = SavePatch::settings(data.settings.clone());
        storage.save_patch_seq(&fresh, [12, 0, 0, 0]).unwrap();
        assert!((storage.load_with_report().data.settings.volume - 0.7).abs() < 1e-5);
        assert_eq!(storage.fence_floor(), 12);

        storage.save_masked(&data, SaveMask::settings()).unwrap();
        assert_eq!(storage.fence_floor(), 13);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_cleanup_legacy_caches_removes_audio_and_covers_dirs() {
        let dir = std::env::temp_dir().join(format!("blm_legacy_cache_test_{}", now_unix_secs()));
        let storage = AppStorage::for_dir(dir.clone());
        let audio_dir = dir.join("cache").join("audio");
        let covers_dir = dir.join("cache").join("covers");
        fs::create_dir_all(&audio_dir).unwrap();
        fs::create_dir_all(&covers_dir).unwrap();
        fs::write(audio_dir.join("song.m4a.cache"), vec![1u8; 4096]).unwrap();
        fs::write(covers_dir.join("thumb.jpg"), vec![2u8; 512]).unwrap();

        storage.cleanup_legacy_caches();
        assert!(!audio_dir.exists());
        assert!(!covers_dir.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_save_patch_merge_and_targeted_write() {
        let dir = std::env::temp_dir().join(format!("blm_patch_test_{}", now_unix_secs()));
        fs::create_dir_all(&dir).unwrap();
        let storage = AppStorage::for_dir(dir.clone());

        let mut p1 = SavePatch::settings(AppSettings {
            volume: 0.35,
            ..Default::default()
        });
        let p2 = SavePatch::settings(AppSettings {
            volume: 0.75,
            ..Default::default()
        });
        p1.merge(p2);
        storage.save_patch_seq(&p1, [1, 0, 0, 0]).unwrap();

        assert!(storage.settings_path().exists());
        assert!(!storage.library_path().exists());
        let loaded = storage.load_with_report().data;
        assert!((loaded.settings.volume - 0.75).abs() < 1e-5);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_downloads_persist_via_library_patch() {
        let dir = std::env::temp_dir().join(format!("blm_dl_persist_{}", now_unix_secs()));
        fs::create_dir_all(&dir).unwrap();
        let storage = AppStorage::for_dir(dir.clone());

        let mut data = PersistedData::default();
        Arc::make_mut(&mut data.downloads).push(DownloadRecord {
            key: "BV1xx:123".to_string(),
            bvid: "BV1xx".to_string(),
            aid: 42,
            cid: 123,
            page: 1,
            title: "Song".to_string(),
            raw_title: "Song Raw".to_string(),
            artist: "Artist".to_string(),
            artist_mid: 7,
            cover_url: "https://i0.hdslb.com/bfs/x.jpg".to_string(),
            duration_secs: 180,
            part_title: None,
            file_name: "Song - Artist.m4a".to_string(),
            file_path: dir.join("Song - Artist.m4a").to_string_lossy().into_owned(),
            quality_label: "High (192k AAC)".to_string(),
            size_bytes: 3_500_000,
            downloaded_at: 1_700_000_000,
        });
        storage.save_masked(&data, SaveMask::library()).unwrap();
        assert!(storage.library_path().exists());

        let loaded = storage.load_with_report().data;
        assert_eq!(loaded.downloads.len(), 1);
        assert_eq!(loaded.downloads[0], data.downloads[0]);

        // A legacy library.json lacking the `downloads` field must load with an empty list.
        fs::write(storage.library_path(), r#"{"favorites":[],"playlists":[]}"#).unwrap();
        let loaded_legacy = storage.load_with_report().data;
        assert!(loaded_legacy.downloads.is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_save_patch_seq_skips_stale_overwrites() {
        let dir = std::env::temp_dir().join(format!("blm_seq_test_{}", now_unix_secs()));
        fs::create_dir_all(&dir).unwrap();
        let storage = AppStorage::for_dir(dir.clone());

        let newer = PersistedData {
            settings: AppSettings {
                volume: 0.9,
                ..Default::default()
            },
            ..Default::default()
        };
        storage
            .save_masked_seq(&newer, SaveMask::settings(), 10)
            .unwrap();

        let stale = SavePatch::settings(AppSettings {
            volume: 0.1,
            ..Default::default()
        });
        storage.save_patch_seq(&stale, [5, 0, 0, 0]).unwrap();

        let loaded = storage.load_with_report().data;
        assert!((loaded.settings.volume - 0.9).abs() < 1e-5);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_select_data_dir_installed_vs_portable() {
        let base = std::env::temp_dir().join(format!("blm_mode_test_{}", now_unix_secs()));
        let installed_exe_dir = base.join("installed");
        let portable_exe_dir = base.join("portable");
        let standard_dir = base.join("os_local_appdata").join("blm-rs");
        fs::create_dir_all(&installed_exe_dir).unwrap();
        fs::create_dir_all(portable_exe_dir.join("blm-data")).unwrap();

        // Installed app (no `blm-data` beside binary) uses OS standard directory
        let chosen_installed = select_data_dir(
            Some(&installed_exe_dir.join("blm-data")),
            standard_dir.clone(),
        );
        assert_eq!(chosen_installed, standard_dir);

        // Portable app (`blm-data/` exists beside binary) uses portable directory
        let chosen_portable = select_data_dir(
            Some(&portable_exe_dir.join("blm-data")),
            standard_dir.clone(),
        );
        assert_eq!(chosen_portable, portable_exe_dir.join("blm-data"));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn test_commit_temp_file_replaces_existing_safely() {
        let dir = std::env::temp_dir().join(format!("blm_commit_tmp_test_{}", now_unix_secs()));
        fs::create_dir_all(&dir).unwrap();
        let dest = dir.join("out.bin");
        let tmp = dir.join("out.bin.tmp");
        fs::write(&dest, b"old").unwrap();
        fs::write(&tmp, b"new").unwrap();
        commit_temp_file(&tmp, &dest).unwrap();
        assert!(!tmp.exists());
        assert_eq!(fs::read(&dest).unwrap(), b"new");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_sanitize_download_filename_avoids_windows_reserved_names() {
        assert_eq!(
            sanitize_download_filename("CON", "", "BV1x", "m4a"),
            "_CON [BV1x].m4a"
        );
        assert_eq!(
            sanitize_download_filename("nul", "", "BV1x", "flac"),
            "_nul [BV1x].flac"
        );
        assert_eq!(
            sanitize_download_filename("", "com1", "BV1x", "m4a"),
            "_com1 [BV1x].m4a"
        );
        assert_eq!(
            sanitize_download_filename("CON.txt", "", "BV1x", "m4a"),
            "_CON.txt [BV1x].m4a"
        );
        assert_eq!(
            sanitize_download_filename("CON", "Artist", "BV1x", "m4a"),
            "CON - Artist [BV1x].m4a"
        );
        assert_eq!(sanitize_download_filename("CON", "", "", "m4a"), "_CON.m4a");
        let long_id = "A".repeat(200);
        let truncated = sanitize_download_filename("CON", "", &long_id, "m4a");
        assert!(truncated.starts_with("_CON ["));
        assert!(truncated.len() <= 255 - 32);
        assert!(truncated.ends_with(".m4a"));
    }

    #[test]
    fn test_unreadable_slice_is_not_overwritten_by_defaults() {
        let dir = std::env::temp_dir().join(format!(
            "blm_unreadable_slice_test_{}_{}",
            now_unix_secs(),
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        let storage = AppStorage::for_dir(dir.clone());
        // A directory in place of settings.json makes the read fail with a non-NotFound I/O error.
        fs::create_dir_all(storage.settings_path()).unwrap();

        let report = storage.load_with_report();
        assert_eq!(report.issues.len(), 1);
        assert!(matches!(
            report.issues[0].kind,
            LoadIssueKind::Corrupt { backup_path: None }
        ));

        let mut data = PersistedData::default();
        data.settings.volume = 0.8;
        let refused = storage
            .save_masked(&data, SaveMask::settings())
            .expect_err("refused slice must fail the save")
            .downcast_ref::<SliceSaveRefused>()
            .expect("refusal must be a SliceSaveRefused, not transient I/O")
            .clone();
        assert!(refused.message.contains("settings.json"));
        assert!(storage.settings_path().is_dir());
        // Unrelated slices still save normally.
        storage.save_masked(&data, SaveMask::history()).unwrap();
        assert!(storage.history_path().exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_unreadable_auth_is_not_overwritten_by_defaults() {
        let dir = std::env::temp_dir().join(format!(
            "blm_unreadable_auth_test_{}_{}",
            now_unix_secs(),
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        let storage = AppStorage::for_dir(dir.clone());
        fs::create_dir_all(storage.auth_path()).unwrap();

        let report = storage.load_with_report();
        assert!(report.data.cookies.is_empty());
        assert!(
            report
                .issues
                .iter()
                .any(|issue| issue.file_name == "auth.json")
        );

        let mut data = PersistedData::default();
        data.cookies
            .insert("SESSDATA".to_string(), "new".to_string());
        assert!(storage.save_masked(&data, SaveMask::auth()).is_err());
        assert!(storage.auth_path().is_dir());

        let mut empty = PersistedData::default();
        empty.cookies.clear();
        assert!(storage.save_masked(&empty, SaveMask::auth()).is_err());
        assert!(storage.auth_path().is_dir());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_legacy_migration_keeps_existing_split_slices() {
        let dir = std::env::temp_dir().join(format!(
            "blm_legacy_merge_test_{}_{}",
            now_unix_secs(),
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        let storage = AppStorage::for_dir(dir.clone());

        let mut current = PersistedData::default();
        Arc::make_mut(&mut current.playlists).push(Playlist {
            id: "keep".to_string(),
            name: "Keep Me".to_string(),
            tracks: Vec::new(),
            created_at: 2,
            linked_fav_id: None,
        });
        storage.save_masked(&current, SaveMask::library()).unwrap();

        let mut legacy = PersistedData::default();
        legacy.settings.volume = 0.42;
        Arc::make_mut(&mut legacy.playlists).push(Playlist {
            id: "old".to_string(),
            name: "Old Legacy List".to_string(),
            tracks: Vec::new(),
            created_at: 1,
            linked_fav_id: None,
        });
        fs::write(
            storage.legacy_state_path(),
            serde_json::to_string_pretty(&legacy).unwrap(),
        )
        .unwrap();

        let report = storage.load_with_report();
        assert!(report.issues.is_empty());
        assert!((report.data.settings.volume - 0.42).abs() < 1e-5);
        assert_eq!(report.data.playlists.len(), 1);
        assert_eq!(report.data.playlists[0].name, "Keep Me");
        assert!(!storage.legacy_state_path().exists());
        assert!(storage.legacy_migration_marker_path().exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_legacy_migration_repersists_corrupt_split_slice() {
        let dir = std::env::temp_dir().join(format!(
            "blm_legacy_corrupt_split_test_{}_{}",
            now_unix_secs(),
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        let storage = AppStorage::for_dir(dir.clone());

        // The split library file exists but is corrupt; legacy state.json holds the real data.
        fs::write(storage.library_path(), b"{ corrupt").unwrap();
        let mut legacy = PersistedData::default();
        Arc::make_mut(&mut legacy.playlists).push(Playlist {
            id: "legacy-list".to_string(),
            name: "Legacy List".to_string(),
            tracks: Vec::new(),
            created_at: 1,
            linked_fav_id: None,
        });
        fs::write(
            storage.legacy_state_path(),
            serde_json::to_string_pretty(&legacy).unwrap(),
        )
        .unwrap();

        let first = storage.load_with_report();
        assert_eq!(first.data.playlists.len(), 1);
        assert_eq!(first.data.playlists[0].name, "Legacy List");
        assert!(!storage.legacy_state_path().exists());

        // A fresh load with no legacy file left must still see the migrated library, proving the
        // restored slice was re-persisted after the corrupt split file was quarantined.
        let second = AppStorage::for_dir(dir.clone()).load_with_report();
        assert_eq!(second.data.playlists.len(), 1);
        assert_eq!(second.data.playlists[0].name, "Legacy List");
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn test_windows_auth_is_dpapi_encrypted() {
        let dir = std::env::temp_dir().join(format!(
            "blm_dpapi_roundtrip_test_{}_{}",
            now_unix_secs(),
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        let storage = AppStorage::for_dir(dir.clone());
        let mut data = PersistedData::default();
        data.cookies
            .insert("SESSDATA".to_string(), "super-secret-cookie".to_string());
        storage.save_masked(&data, SaveMask::auth()).unwrap();

        let raw = fs::read(storage.auth_path()).unwrap();
        assert!(raw.starts_with(AUTH_DPAPI_MAGIC));
        assert!(
            !raw.windows(b"super-secret-cookie".len())
                .any(|w| w == b"super-secret-cookie"),
            "plaintext cookie must not appear in auth.json"
        );

        let report = storage.load_with_report();
        assert!(report.issues.is_empty());
        assert_eq!(
            report.data.cookies.get("SESSDATA").map(String::as_str),
            Some("super-secret-cookie")
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn test_windows_auth_migrates_plaintext_and_quarantines_bad_ciphertext() {
        let dir = std::env::temp_dir().join(format!(
            "blm_dpapi_migration_test_{}_{}",
            now_unix_secs(),
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        let storage = AppStorage::for_dir(dir.clone());
        fs::write(storage.auth_path(), br#"{"SESSDATA":"legacy-secret"}"#).unwrap();

        let report = storage.load_with_report();
        assert!(report.issues.is_empty());
        assert_eq!(
            report.data.cookies.get("SESSDATA").map(String::as_str),
            Some("legacy-secret")
        );
        let migrated = fs::read(storage.auth_path()).unwrap();
        assert!(migrated.starts_with(AUTH_DPAPI_MAGIC));
        assert!(
            !migrated
                .windows(b"legacy-secret".len())
                .any(|w| w == b"legacy-secret")
        );

        let mut undecryptable = AUTH_DPAPI_MAGIC.to_vec();
        undecryptable.extend_from_slice(b"not-valid-dpapi-ciphertext");
        fs::write(storage.auth_path(), &undecryptable).unwrap();
        let report = storage.load_with_report();
        assert!(report.data.cookies.is_empty());
        assert_eq!(report.issues.len(), 1);
        assert_eq!(report.issues[0].file_name, "auth.json");
        assert_eq!(report.issues[0].kind, LoadIssueKind::AuthDecryptFailed);
        // Decrypt failure must preserve the original `auth.json` untouched on disk.
        assert!(storage.auth_path().exists());
        assert_eq!(fs::read(storage.auth_path()).unwrap(), undecryptable);
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn test_windows_undecryptable_auth_backed_up_before_overwrite() {
        let dir = std::env::temp_dir().join(format!(
            "blm_dpapi_backup_test_{}_{}",
            now_unix_secs(),
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        let storage = AppStorage::for_dir(dir.clone());
        let mut undecryptable = AUTH_DPAPI_MAGIC.to_vec();
        undecryptable.extend_from_slice(b"ciphertext-from-another-pc");
        fs::write(storage.auth_path(), &undecryptable).unwrap();

        let mut data = PersistedData::default();
        data.cookies
            .insert("SESSDATA".to_string(), "new-login".to_string());
        storage.save_masked(&data, SaveMask::auth()).unwrap();

        let backups: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("auth.json.undecryptable-")
            })
            .collect();
        assert_eq!(backups.len(), 1);
        assert_eq!(fs::read(&backups[0]).unwrap(), undecryptable);
        let report = storage.load_with_report();
        assert!(report.issues.is_empty());
        assert_eq!(
            report.data.cookies.get("SESSDATA").map(String::as_str),
            Some("new-login")
        );
        // Successful decode makes the undecryptable backup stale; sign-out also removes any.
        assert!(!backups[0].exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn test_windows_empty_auth_save_preserves_undecryptable_file() {
        let dir = std::env::temp_dir().join(format!(
            "blm_dpapi_empty_logout_test_{}_{}",
            now_unix_secs(),
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        let storage = AppStorage::for_dir(dir.clone());
        let mut undecryptable = AUTH_DPAPI_MAGIC.to_vec();
        undecryptable.extend_from_slice(b"ciphertext-from-another-pc");
        fs::write(storage.auth_path(), &undecryptable).unwrap();

        // An implicit empty-auth save (e.g. startup defaults / logout while not signed in on this
        // machine) must not destroy credentials that belong to another Windows user or PC.
        let data = PersistedData::default();
        storage.save_masked(&data, SaveMask::auth()).unwrap();

        assert!(storage.auth_path().exists());
        assert_eq!(fs::read(storage.auth_path()).unwrap(), undecryptable);
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn test_keyring_auth_roundtrip_migration_and_logout() {
        let dir = std::env::temp_dir().join(format!(
            "blm_keyring_roundtrip_test_{}_{}",
            now_unix_secs(),
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        auth_keyring::set_unavailable(&dir, false);
        let storage = AppStorage::for_dir(dir.clone());

        // New saves go to the keyring instead of a plaintext file.
        let mut data = PersistedData::default();
        data.cookies
            .insert("SESSDATA".to_string(), "keyring-secret".to_string());
        storage.save_masked(&data, SaveMask::auth()).unwrap();
        assert!(!storage.auth_path().exists());
        assert!(auth_persisted(&storage));

        let report = AppStorage::for_dir(dir.clone()).load_with_report();
        assert!(report.issues.is_empty());
        assert_eq!(
            report.data.cookies.get("SESSDATA").map(String::as_str),
            Some("keyring-secret")
        );

        // Logging out removes the keyring entry.
        let mut logged_out = report.data;
        logged_out.cookies.clear();
        storage.save_masked(&logged_out, SaveMask::auth()).unwrap();
        assert!(!auth_persisted(&storage));
        let after = AppStorage::for_dir(dir.clone()).load_with_report();
        assert!(after.data.cookies.is_empty());
        assert!(after.issues.is_empty());

        // A legacy plaintext file is migrated into the keyring and removed.
        fs::write(
            storage.auth_path(),
            br#"{"SESSDATA":"legacy-keyring-secret"}"#,
        )
        .unwrap();
        let migrated = AppStorage::for_dir(dir.clone()).load_with_report();
        assert!(migrated.issues.is_empty());
        assert_eq!(
            migrated.data.cookies.get("SESSDATA").map(String::as_str),
            Some("legacy-keyring-secret")
        );
        assert!(!storage.auth_path().exists());
        assert!(auth_persisted(&storage));

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn test_keyring_unavailable_falls_back_to_private_file() {
        let dir = std::env::temp_dir().join(format!(
            "blm_keyring_fallback_test_{}_{}",
            now_unix_secs(),
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        auth_keyring::set_unavailable(&dir, true);
        let storage = AppStorage::for_dir(dir.clone());

        let mut data = PersistedData::default();
        data.cookies
            .insert("SESSDATA".to_string(), "fallback-secret".to_string());
        storage.save_masked(&data, SaveMask::auth()).unwrap();
        assert!(storage.auth_path().exists());
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(storage.auth_path())
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }

        let report = AppStorage::for_dir(dir.clone()).load_with_report();
        assert_eq!(
            report.data.cookies.get("SESSDATA").map(String::as_str),
            Some("fallback-secret")
        );
        assert!(
            report
                .issues
                .iter()
                .any(|issue| issue.kind == LoadIssueKind::AuthKeyringUnavailable)
        );

        auth_keyring::set_unavailable(&dir, false);
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn test_logout_shadows_keyring_when_delete_unavailable() {
        let dir = std::env::temp_dir().join(format!(
            "blm_keyring_logout_shadow_test_{}_{}",
            now_unix_secs(),
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        auth_keyring::set_unavailable(&dir, false);
        let storage = AppStorage::for_dir(dir.clone());

        let mut data = PersistedData::default();
        data.cookies
            .insert("SESSDATA".to_string(), "stale-secret".to_string());
        storage.save_masked(&data, SaveMask::auth()).unwrap();
        assert!(auth_persisted(&storage));

        // Signing out while the keyring cannot be cleared must not leave the old
        // keyring secret able to log the user back in on the next launch.
        auth_keyring::set_unavailable(&dir, true);
        let mut logged_out = data;
        logged_out.cookies.clear();
        storage.save_masked(&logged_out, SaveMask::auth()).unwrap();
        assert!(storage.auth_path().exists());

        auth_keyring::set_unavailable(&dir, false);
        let report = AppStorage::for_dir(dir.clone()).load_with_report();
        assert!(report.data.cookies.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn test_missing_fallback_with_unavailable_keyring_reports_issue() {
        let dir = std::env::temp_dir().join(format!(
            "blm_keyring_missing_unavailable_test_{}_{}",
            now_unix_secs(),
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        auth_keyring::set_unavailable(&dir, true);
        let storage = AppStorage::for_dir(dir.clone());
        let report = storage.load_with_report();
        assert!(report.data.cookies.is_empty());
        assert!(
            report
                .issues
                .iter()
                .any(|issue| issue.kind == LoadIssueKind::AuthKeyringUnavailable)
        );
        auth_keyring::set_unavailable(&dir, false);
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn test_keyring_corrupt_secret_is_reported() {
        let dir = std::env::temp_dir().join(format!(
            "blm_keyring_corrupt_test_{}_{}",
            now_unix_secs(),
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        auth_keyring::set_unavailable(&dir, false);
        auth_keyring::write(&dir, "{ not valid json").unwrap();
        let storage = AppStorage::for_dir(dir.clone());

        let report = storage.load_with_report();
        assert!(report.data.cookies.is_empty());
        assert_eq!(report.issues.len(), 1);
        assert_eq!(report.issues[0].kind, LoadIssueKind::AuthKeyringCorrupt);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_corrupt_split_files_are_quarantined() {
        let dir = std::env::temp_dir().join(format!(
            "blm_corrupt_split_test_{}_{}",
            now_unix_secs(),
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        let storage = AppStorage::for_dir(dir.clone());
        let corrupt_bytes = b"{ this is not valid json";
        let files = [
            (storage.settings_path(), "settings.json"),
            (storage.library_path(), "library.json"),
            (storage.history_path(), "history.json"),
            (storage.auth_path(), "auth.json"),
        ];
        for (path, _) in &files {
            fs::write(path, corrupt_bytes).unwrap();
        }

        let report = storage.load_with_report();
        assert_eq!(report.issues.len(), files.len());
        assert!(report.data.favorites.is_empty());
        assert!(report.data.playlists.is_empty());
        assert!(report.data.history.is_empty());
        assert!(report.data.cookies.is_empty());

        let mut backups = Vec::new();
        for (path, name) in &files {
            assert!(!path.exists(), "{name} should be moved aside");
            let issue = report
                .issues
                .iter()
                .find(|issue| issue.file_name == *name)
                .unwrap_or_else(|| panic!("missing issue for {name}"));
            let LoadIssueKind::Corrupt {
                backup_path: Some(backup),
            } = &issue.kind
            else {
                panic!("expected corrupt backup path for {name}");
            };
            assert_eq!(fs::read(backup).unwrap(), corrupt_bytes);
            let backup_name = backup.file_name().unwrap().to_string_lossy();
            assert!(
                backup_name.starts_with(&format!("{name}.corrupt-")),
                "unexpected backup name: {backup_name}"
            );
            backups.push(backup.clone());
        }

        // A subsequent save recreates fresh files without touching the preserved backups.
        let mut fresh = PersistedData::default();
        fresh.settings.volume = 0.3;
        fresh
            .cookies
            .insert("buvid3".to_string(), "fresh".to_string());
        storage.save_masked(&fresh, SaveMask::all()).unwrap();
        for (path, name) in &files {
            if *name == "auth.json" {
                assert!(auth_persisted(&storage));
            } else {
                assert!(path.exists());
            }
        }
        for backup in &backups {
            let name = backup.file_name().unwrap().to_string_lossy();
            if name.starts_with("auth.json.corrupt-") {
                // Fresh auth credentials replace stale quarantined cookie backups.
                assert!(!backup.exists());
            } else {
                assert_eq!(fs::read(backup).unwrap(), corrupt_bytes);
            }
        }
        assert!(storage.load_with_report().issues.is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_valid_split_files_produce_no_issues() {
        let dir = std::env::temp_dir().join(format!(
            "blm_valid_split_test_{}_{}",
            now_unix_secs(),
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        let storage = AppStorage::for_dir(dir.clone());
        let mut data = PersistedData::default();
        data.settings.volume = 0.55;
        data.cookies
            .insert("SESSDATA".to_string(), "secret".to_string());
        storage.save_masked(&data, SaveMask::all()).unwrap();

        let report = storage.load_with_report();
        assert!(report.issues.is_empty());
        assert!((report.data.settings.volume - 0.55).abs() < 1e-5);
        assert_eq!(
            report.data.cookies.get("SESSDATA").map(String::as_str),
            Some("secret")
        );
        let corrupt_backups = fs::read_dir(&dir)
            .unwrap()
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.file_name().to_string_lossy().contains(".corrupt-"))
            .count();
        assert_eq!(corrupt_backups, 0);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_corrupt_legacy_state_is_quarantined() {
        let dir = std::env::temp_dir().join(format!(
            "blm_corrupt_legacy_test_{}_{}",
            now_unix_secs(),
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        let storage = AppStorage::for_dir(dir.clone());
        let corrupt_bytes = b"not json at all";
        fs::write(storage.legacy_state_path(), corrupt_bytes).unwrap();

        let report = storage.load_with_report();
        assert_eq!(report.issues.len(), 1);
        assert_eq!(report.issues[0].file_name, "state.json");
        assert!(report.data.playlists.is_empty());
        let LoadIssueKind::Corrupt {
            backup_path: Some(backup),
        } = &report.issues[0].kind
        else {
            panic!("expected corrupt backup path for state.json");
        };
        assert!(!storage.legacy_state_path().exists());
        assert_eq!(fs::read(backup).unwrap(), corrupt_bytes);
        let backup_name = backup.file_name().unwrap().to_string_lossy();
        assert!(backup_name.starts_with("state.json.corrupt-"));

        let _ = fs::remove_dir_all(&dir);
    }
}
