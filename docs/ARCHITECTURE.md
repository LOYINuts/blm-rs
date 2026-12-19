# Architecture

## Overview

```mermaid
flowchart TD
    UI["src/ui/ (CPUI windows, mini mode, floating lyrics, dialogs)"]
    I18N["src/i18n.rs (Fluent .ftl locales)"]
    State["src/state.rs (AppState + Tokio + AsyncEvent)"]
    Bili["src/bili/ (WBI, charts, feed, search, playurl, auth)"]
    Audio["src/audio/ (Audio thread, SymphoniaSource, Rodio, EQ)"]
    Lyrics["src/lyrics.rs (Query extraction, LRCLIB + NetEase)"]
    Covers["src/covers.rs (RAM L1 + SQLite L2 covers)"]
    Store["src/storage/ (Split atomic JSON)"]

    UI <--> State
    UI --> I18N
    State --> Bili
    State --> Audio
    State --> Lyrics
    State --> Covers
    State --> Store
```

## Modules

| Path | Role |
| :--- | :--- |
| `src/main.rs` | Entry point, single-instance guard, CPUI startup, `#[ignore]` live E2E test |
| `src/state.rs` | Central `AppState`, Tokio runtime, `AsyncEvent` loop, debounced dirty saves |
| `src/models.rs` | Pure domain types (`Track`, `DownloadRecord`, `VideoDetail`, `ChartPeriod`, `Playlist`, `AppSettings`) |
| `src/bili/` | HTTP client, WBI signing (`wbi.rs`), QR/Cookie/cURL/JSON auth (`auth.rs`), Bilibili APIs (`api.rs`) |
| `src/audio/` | Dedicated audio thread, streaming `MediaSource`, `SymphoniaSource` (`0.6`: AAC/FLAC/MP3/MP4/Ogg Vorbis/WebM MKV), `Rodio` (`0.23`), 10-band EQ (`eq.rs`) |
| `src/lyrics.rs` | Song/artist query extraction, concurrent LRCLIB + NetEase LRC search, bilingual merge |
| `src/covers.rs` | Async cover loader with CDN allowlist, thumbnail L1/L2 cache, and HD RAM cache |
| `src/storage/` | Atomic split JSON persistence, corrupt-file quarantine, and portable/installed path selection |
| `src/logging.rs` | Non-blocking rotating file logger (`blm-log` thread) and crash panic backtrace hook |
| `src/i18n.rs` | CPUI Fluent loader (`include_str!` catalogs in `locales/<tag>/app.ftl`) |
| `src/platform.rs` | OS file/URL openers, reveal-in-file-manager, and UTF-8 system font enumeration |
| `src/wake.rs` | Late-bound wake callback slot shared between background workers and the UI loop |
| `src/ui/` | Modular CPUI 0.4 views (`mod.rs`, `actions.rs`, `theme.rs`, `widgets.rs`, `discover.rs`, `now_playing.rs`, `library.rs`, `downloads.rs`, `settings.rs`, `player.rs`, `dialogs.rs`) |
| `build.rs` | Compiles `assets/app.rc` (`assets/icon.ico`) via `windres` on Windows |

## Threading

1. **UI thread**: Runs CPUI's synchronous event/render loop (`Window::MAIN` + optional `desktop_lyrics` overlay). Drains `AsyncEvent` in `AppState::tick()`, reads `AudioSnapshot`, and idles at 0% CPU when nothing is animating (`next_repaint_interval() == None`).
2. **Tokio runtime**: Executes Bilibili API requests, audio streaming, LRC search, cover fetches, and debounced saves (blocking file I/O and SQLite run on `spawn_blocking`; concurrent cover fetches and L2 DB operations are bounded by semaphores).
3. **Audio thread (`blm-audio`)**: Owns `rodio::MixerDeviceSink` and `rodio::Player`, coalesces queued `AudioCmd`s, monitors output device disconnects, and runs packet-batched 10-band EQ inside `SymphoniaSource`.

## CPUI Boundary

CPUI windowing and widgets live in `src/ui/` and `src/main.rs`, with `Bitmap` in `src/covers.rs` and `Locale`/`Translations` in `src/i18n.rs`. Core audio DSP, Bilibili signing/models, lyrics, and storage have no widget dependencies.

## Streaming & Data Layout

- **Audio streaming (0 disk cache)**: Official `upos-*` CDNs are prioritized over PCDN mirrors. Tracks ≤ 20 MB stream over a single continuous HTTP GET starting playback after 48 KB; streams > 20 MB (and Hi-Res FLAC) use a 2 MB (`8 × 256 KB`) HTTP Range sliding window with 2-chunk read-ahead.
- **Downloads**: Explicit user downloads are cancellable and stream to a unique `.part.<pid>.<seq>` file before an atomic commit into the downloads directory (stale parts are pruned at startup). Records persist in `library.json`; playback prefers the local decode path when a matching downloaded file is available (backfilling resolved `cid`/duration metadata) and falls back to streaming if the file is missing or unreadable. The Downloads page supports play/play-all, reveal in folder, and confirmed file deletion, stopping active playback before removal on Windows.
- **Cover cache**: 128-entry (`160×160`, ~13 MB) RAM L1 + 64 MB single-file SQLite L2 (`cache/covers.db`, oldest-created FIFO eviction, read before acquiring network permits), plus a 16-entry HD RAM cache (`@640w.webp`) for hero views.
- **Persistence**: Installed builds write to the OS standard data dir (`%LOCALAPPDATA%\blm-rs` on Windows, `~/Library/Application Support/blm-rs` on macOS, `~/.local/share/blm-rs` on Linux). Portable builds (when `blm-data/` already exists or `.portable`/`portable` is present beside the binary — beside `.app` on macOS — and the target directory is writable) store everything in `blm-data/`, falling back to the OS data dir otherwise.

```text
<data_dir>/
├── settings.json       # UI preferences, font/scale, quality, EQ, download path
├── library.json        # Favorites, playlists (including linked Bili folder IDs), and download records
├── history.json        # Playback history (batched flush)
├── auth.json           # Fallback Bilibili cookies (DPAPI-encrypted on Windows; macOS Keychain / Linux Secret Service normally store credentials outside this file; private 0600 fallback)
├── auth.json.corrupt-* # Quarantined unreadable auth backups (removed on next auth save/clear)
├── auth.json.undecryptable-* # Backups made before overwriting undecryptable DPAPI auth (removed on successful load/sign-out)
├── cache/
│   └── covers.db       # Single-file SQLite thumbnail cache
├── logs/
│   ├── blm-rs.log      # Rotating runtime & crash panic log (1 MB × 2 archives)
│   └── blm-rs.panic.log # Synchronous panic fallback used if the logger lock is busy
└── downloads/          # User-downloaded audio files
```
