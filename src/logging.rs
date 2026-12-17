//! Minimal non-blocking file logging and panic diagnostics.
//!
//! Log lines are formatted on the caller's thread, then handed to a dedicated writer thread so
//! the CPUI thread never performs disk I/O. Panics bypass the queue and synchronously append a
//! record (with a captured backtrace) before the default panic hook runs.

use std::any::Any;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, Once, OnceLock, TryLockError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::models::civil_from_days;

const LOG_DIR_NAME: &str = "logs";
const LOG_FILE_NAME: &str = "blm-rs.log";
/// Separate file for panic fallback writes when the logger lock is busy, avoiding a competing
/// handle / interleaved append against `blm-rs.log` on Windows.
const PANIC_FALLBACK_LOG_FILE_NAME: &str = "blm-rs.panic.log";
const MAX_LOG_BYTES: u64 = 1024 * 1024;
const MAX_ROTATED_FILES: u32 = 2;
const LOG_QUEUE_CAPACITY: usize = 512;
const PANIC_LOCK_RETRIES: u8 = 8;
const PANIC_LOCK_WAIT_STEP: Duration = Duration::from_millis(5);
const FLUSH_TIMEOUT: Duration = Duration::from_millis(200);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Level {
    Info,
    Warn,
    Error,
}

impl Level {
    const fn label(self) -> &'static str {
        match self {
            Self::Info => "INFO",
            Self::Warn => "WARN",
            Self::Error => "ERROR",
        }
    }
}

enum LogMessage {
    Line(String),
    Flush(SyncSender<()>),
}

struct LogFile {
    file: File,
    size: u64,
}

struct SharedSink {
    dir: PathBuf,
    max_bytes: u64,
    state: Mutex<Option<LogFile>>,
}

impl SharedSink {
    fn new(dir: PathBuf, max_bytes: u64) -> Arc<Self> {
        // Defer directory/file creation to the background `blm-log` thread so startup never
        // blocks the UI.
        Arc::new(Self {
            dir,
            max_bytes,
            state: Mutex::new(None),
        })
    }

    fn write_line(&self, line: &str) {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.as_ref().is_some_and(|log| log.size >= self.max_bytes) {
            *guard = None;
            if !rotate_logs(&self.dir) {
                return;
            }
        }
        if guard.is_none() {
            *guard = open_log_file(&self.dir, self.max_bytes);
        }
        let Some(log) = guard.as_mut() else {
            return;
        };
        if write_and_flush(&mut log.file, line, false) {
            log.size = log.size.saturating_add(line.len() as u64);
        } else {
            *guard = None;
        }
    }

    fn write_panic_line(&self, line: &str) {
        // Briefly yield if the logger thread is mid-write/rotate so we don't open a competing
        // file handle on Windows, while keeping a strict ~40ms ceiling to avoid self-deadlock.
        let mut written = false;
        for attempt in 0..PANIC_LOCK_RETRIES {
            match self.state.try_lock() {
                Ok(mut guard) => {
                    written = self.write_panic_locked(&mut guard, line);
                    break;
                }
                Err(TryLockError::Poisoned(poisoned)) => {
                    let mut guard = poisoned.into_inner();
                    written = self.write_panic_locked(&mut guard, line);
                    break;
                }
                Err(TryLockError::WouldBlock) => {
                    if attempt + 1 < PANIC_LOCK_RETRIES {
                        std::thread::sleep(PANIC_LOCK_WAIT_STEP);
                    }
                }
            }
        }
        if !written {
            append_sync(&self.dir.join(PANIC_FALLBACK_LOG_FILE_NAME), line);
        }
    }

    fn write_panic_locked(&self, guard: &mut Option<LogFile>, line: &str) -> bool {
        if guard.as_ref().is_some_and(|log| log.size >= self.max_bytes) {
            *guard = None;
            if !rotate_logs(&self.dir) {
                return false;
            }
        }
        if guard.is_none() {
            *guard = open_log_file(&self.dir, self.max_bytes);
        }
        let Some(log) = guard.as_mut() else {
            return false;
        };
        if write_and_flush(&mut log.file, line, true) {
            log.size = log.size.saturating_add(line.len() as u64);
            true
        } else {
            *guard = None;
            false
        }
    }
}

fn write_and_flush(file: &mut File, line: &str, sync: bool) -> bool {
    if file.write_all(line.as_bytes()).is_err() {
        return false;
    }
    let _ = file.flush();
    if sync {
        let _ = file.sync_data();
    }
    true
}

fn append_sync(path: &Path, line: &str) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = file.write_all(line.as_bytes());
        let _ = file.flush();
        let _ = file.sync_data();
    }
}

fn regular_file_len(path: &Path) -> Option<u64> {
    fs::symlink_metadata(path)
        .ok()
        .filter(|metadata| metadata.is_file())
        .map(|metadata| metadata.len())
}

fn open_log_file(dir: &Path, max_bytes: u64) -> Option<LogFile> {
    let _ = fs::create_dir_all(dir);
    let path = dir.join(LOG_FILE_NAME);
    if regular_file_len(&path).is_some_and(|len| len >= max_bytes) && !rotate_logs(dir) {
        return None;
    }
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .ok()?;
    let size = file.metadata().map(|m| m.len()).unwrap_or(0);
    Some(LogFile { file, size })
}

fn rotate_logs(dir: &Path) -> bool {
    let current = dir.join(LOG_FILE_NAME);
    let archived = |idx: u32| dir.join(format!("{LOG_FILE_NAME}.{idx}"));
    let oldest = archived(MAX_ROTATED_FILES);
    if regular_file_len(&oldest).is_some() {
        let _ = fs::remove_file(&oldest);
    }
    for idx in (2..=MAX_ROTATED_FILES).rev() {
        let src = archived(idx - 1);
        if regular_file_len(&src).is_some() {
            let dest = archived(idx);
            if fs::rename(&src, &dest).is_err() {
                let _ = fs::remove_file(&dest);
                let _ = fs::rename(&src, &dest);
            }
        }
    }
    if regular_file_len(&current).is_some() {
        let dest = archived(1);
        if fs::rename(&current, &dest).is_err() {
            let _ = fs::remove_file(&dest);
            if fs::rename(&current, &dest).is_err() {
                // If another process keeps the active log open on Windows, renaming fails.
                // Truncate in place so the log cannot grow past its configured bound.
                let truncated = OpenOptions::new()
                    .write(true)
                    .truncate(true)
                    .open(&current)
                    .is_ok();
                if !truncated {
                    return false;
                }
            }
        }
    }
    true
}

struct LoggerHandle {
    tx: Option<SyncSender<LogMessage>>,
    sink: Arc<SharedSink>,
    dropped: AtomicU64,
}

static LOGGER: OnceLock<LoggerHandle> = OnceLock::new();
static INIT: Once = Once::new();
static PANIC_HOOK: Once = Once::new();

/// Initializes file logging under `<data_dir>/logs` and installs the panic hook.
///
/// Safe to call more than once; only the first call binds the log directory.
pub fn init(data_dir: &Path) {
    INIT.call_once(|| {
        let dir = data_dir.join(LOG_DIR_NAME);
        let sink = SharedSink::new(dir, MAX_LOG_BYTES);
        let (tx, rx) = mpsc::sync_channel::<LogMessage>(LOG_QUEUE_CAPACITY);
        let writer_sink = Arc::clone(&sink);
        let spawned = std::thread::Builder::new()
            .name("blm-log".to_string())
            .spawn(move || {
                while let Ok(message) = rx.recv() {
                    match message {
                        LogMessage::Line(line) => writer_sink.write_line(&line),
                        LogMessage::Flush(ack) => {
                            let _ = ack.try_send(());
                        }
                    }
                }
            })
            .is_ok();
        let _ = LOGGER.set(LoggerHandle {
            tx: spawned.then_some(tx),
            sink,
            dropped: AtomicU64::new(0),
        });
    });
    install_panic_hook();
}

pub fn info(message: impl AsRef<str>) {
    log(Level::Info, message.as_ref());
}

pub fn warn(message: impl AsRef<str>) {
    log(Level::Warn, message.as_ref());
}

pub fn error(message: impl AsRef<str>) {
    log(Level::Error, message.as_ref());
}

fn log(level: Level, message: &str) {
    let Some(handle) = LOGGER.get() else {
        return;
    };
    let Some(tx) = handle.tx.as_ref() else {
        return;
    };
    match tx.try_send(LogMessage::Line(format_record(level, message))) {
        Ok(()) => report_dropped_lines(handle, tx),
        Err(TrySendError::Full(_)) => {
            handle.dropped.fetch_add(1, Ordering::Relaxed);
        }
        Err(TrySendError::Disconnected(_)) => {}
    }
}

fn report_dropped_lines(handle: &LoggerHandle, tx: &SyncSender<LogMessage>) {
    let dropped = handle.dropped.swap(0, Ordering::Relaxed);
    if dropped == 0 {
        return;
    }
    let notice = LogMessage::Line(format_record(
        Level::Warn,
        &format!("log queue full: dropped {dropped} line(s)"),
    ));
    if matches!(tx.try_send(notice), Err(TrySendError::Full(_))) {
        handle.dropped.fetch_add(dropped, Ordering::Relaxed);
    }
}

/// Waits at most `FLUSH_TIMEOUT` for queued log lines to be written (used during clean shutdown).
pub fn flush() {
    let Some(handle) = LOGGER.get() else {
        return;
    };
    let Some(tx) = handle.tx.as_ref() else {
        return;
    };
    let deadline = Instant::now() + FLUSH_TIMEOUT;
    report_dropped_lines(handle, tx);
    let (ack_tx, ack_rx) = mpsc::sync_channel(1);
    let mut message = LogMessage::Flush(ack_tx);
    loop {
        match tx.try_send(message) {
            Ok(()) => break,
            Err(TrySendError::Full(returned)) => {
                if Instant::now() >= deadline {
                    return;
                }
                message = returned;
                std::thread::sleep(Duration::from_millis(1));
            }
            Err(TrySendError::Disconnected(_)) => return,
        }
    }
    let remaining = deadline.saturating_duration_since(Instant::now());
    if !remaining.is_zero() {
        let _ = ack_rx.recv_timeout(remaining);
    }
}

fn install_panic_hook() {
    PANIC_HOOK.call_once(|| {
        let default_hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let thread = std::thread::current();
            let thread_name = thread.name().unwrap_or("<unnamed>");
            let location = info
                .location()
                .map(|loc| format!("{}:{}:{}", loc.file(), loc.line(), loc.column()))
                .unwrap_or_else(|| "<unknown>".to_string());
            let payload = panic_payload(info.payload());
            let backtrace = std::backtrace::Backtrace::force_capture();
            let message =
                format!("PANIC thread={thread_name} at {location}: {payload}\n{backtrace}");
            let record = format_record(Level::Error, &message);
            if let Some(handle) = LOGGER.get() {
                handle.sink.write_panic_line(&record);
            }
            default_hook(info);
        }));
    });
}

fn panic_payload(payload: &(dyn Any + Send)) -> &str {
    if let Some(s) = payload.downcast_ref::<&str>() {
        s
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.as_str()
    } else {
        "<non-string panic payload>"
    }
}

fn format_record(level: Level, message: &str) -> String {
    let mut record = String::with_capacity(message.len() + 48);
    record.push_str(&format_utc_timestamp(SystemTime::now()));
    record.push_str(" [");
    record.push_str(level.label());
    record.push_str("] ");
    record.push_str(message);
    if !message.ends_with('\n') {
        record.push('\n');
    }
    record
}

fn format_utc_timestamp(time: SystemTime) -> String {
    let duration = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    let secs = duration.as_secs();
    let millis = duration.subsec_millis();
    let days = (secs / 86_400) as i64;
    let secs_of_day = secs % 86_400;
    let (year, month, day) = civil_from_days(days);
    let hour = secs_of_day / 3600;
    let minute = (secs_of_day % 3600) / 60;
    let second = secs_of_day % 60;
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn temp_log_dir(tag: &str) -> PathBuf {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "blm_logging_test_{}_{}_{}",
            tag,
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn test_format_utc_timestamp() {
        assert_eq!(format_utc_timestamp(UNIX_EPOCH), "1970-01-01T00:00:00.000Z");
        assert_eq!(
            format_utc_timestamp(UNIX_EPOCH + Duration::from_secs(1_700_000_000)),
            "2023-11-14T22:13:20.000Z"
        );
    }

    #[test]
    fn test_format_record_contains_level_and_message() {
        let line = format_record(Level::Warn, "hello");
        assert!(line.ends_with(" [WARN] hello\n"));
        let multiline = format_record(Level::Error, "line1\nline2");
        assert!(multiline.ends_with(" [ERROR] line1\nline2\n"));
    }

    #[test]
    fn test_log_sink_writes_and_rotates() {
        let dir = temp_log_dir("rotate");
        let sink = SharedSink::new(dir.clone(), 64);
        for ch in ["a", "b", "c"] {
            let message = ch.repeat(40);
            sink.write_line(&format_record(Level::Info, &message));
        }

        let current = fs::read_to_string(dir.join(LOG_FILE_NAME)).unwrap();
        assert!(current.contains(&"c".repeat(40)));
        assert!(!current.contains(&"a".repeat(40)));

        let first_archive = fs::read_to_string(dir.join(format!("{LOG_FILE_NAME}.2"))).unwrap();
        assert!(first_archive.contains(&"a".repeat(40)));
        let second_archive = fs::read_to_string(dir.join(format!("{LOG_FILE_NAME}.1"))).unwrap();
        assert!(second_archive.contains(&"b".repeat(40)));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_log_sink_open_failure_preserves_rotated_archives() {
        let dir = temp_log_dir("open_fail");
        // Put a directory at `blm-rs.log` so opening it as a file fails.
        fs::create_dir_all(dir.join(LOG_FILE_NAME)).unwrap();
        let archive1 = dir.join(format!("{LOG_FILE_NAME}.1"));
        fs::write(&archive1, "important previous crash").unwrap();

        let sink = SharedSink::new(dir.clone(), 64);
        for _ in 0..4 {
            sink.write_line(&format_record(Level::Error, "cannot open"));
        }

        assert!(dir.join(LOG_FILE_NAME).is_dir());
        assert!(!dir.join(format!("{LOG_FILE_NAME}.2")).exists());
        assert_eq!(
            fs::read_to_string(&archive1).unwrap(),
            "important previous crash"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_log_sink_truncates_when_archive_rotation_is_blocked() {
        let dir = temp_log_dir("rotate_blocked");
        // A directory at the first archive path blocks renaming the active log on every platform.
        fs::create_dir_all(dir.join(format!("{LOG_FILE_NAME}.1"))).unwrap();
        let sink = SharedSink::new(dir.clone(), 64);
        sink.write_line(&format_record(Level::Info, &"a".repeat(80)));
        sink.write_line(&format_record(Level::Info, &"b".repeat(40)));

        let current = fs::read_to_string(dir.join(LOG_FILE_NAME)).unwrap();
        assert!(current.contains(&"b".repeat(40)));
        assert!(!current.contains(&"a".repeat(80)));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_log_sink_panic_line_creates_and_rotates_log() {
        let dir = temp_log_dir("panic");
        let sink = SharedSink::new(dir.clone(), 64);
        sink.write_panic_line("first panic record\n");
        let current = fs::read_to_string(dir.join(LOG_FILE_NAME)).unwrap();
        assert_eq!(current, "first panic record\n");

        sink.write_line(&format_record(Level::Info, &"x".repeat(64)));
        sink.write_panic_line("second panic record\n");
        let archives: Vec<String> = (1..=MAX_ROTATED_FILES)
            .map(|idx| {
                fs::read_to_string(dir.join(format!("{LOG_FILE_NAME}.{idx}"))).unwrap_or_default()
            })
            .collect();
        let current = fs::read_to_string(dir.join(LOG_FILE_NAME)).unwrap();
        assert!(
            current.contains("second panic record")
                || archives.iter().any(|a| a.contains("second panic record"))
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
