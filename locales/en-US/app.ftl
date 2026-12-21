# blm-rs English (US) Fluent translations — source locale

app-subtitle = Unofficial Bilibili music client
app-title = blm-rs

## Sidebar navigation
nav-section-online = Online
nav-section-library = Library
nav-discover = Discover
nav-search = Search / BV
nav-now-playing = Now Playing
nav-video-detail = Video Parts
nav-favorites = Liked Songs
nav-playlists = Playlists
nav-bili-favs = Bilibili Favs
nav-history = History
nav-queue = Queue
nav-downloads = Downloads
nav-equalizer = Equalizer
nav-settings = Settings

## Account
account-login = Sign In Bilibili
account-logout = Sign Out
account-vip = VIP
account-signed-in = Signed In

## Theme & language
theme-light-short = Light
theme-dark-short = Dark
theme-preset-classic = Classic Slate
theme-preset-monochrome = Monochrome
theme-preset-emerald = Emerald
theme-preset-amber = Warm Amber
theme-preset-violet = Violet
theme-preset-bili-pink = Sakura Pink
lang-system = Follow System

## Playback modes
repeat-list-loop = Repeat All
repeat-single-loop = Repeat One
repeat-shuffle = Shuffle
repeat-sequential = Sequential

## Equalizer presets
eq-preset-0 = Flat
eq-preset-1 = Bass Boost
eq-preset-2 = Vocal Clarity
eq-preset-3 = ACG / Anime
eq-preset-4 = Pop
eq-preset-5 = Rock
eq-preset-6 = Live Stage

## Search bar
topbar-search-placeholder = Search tracks, artists, or paste a BV ID / Bilibili URL (Enter)...
topbar-search-btn = Search

## Common actions
common-play = Play
common-pause = Pause
common-play-all = Play All
common-refresh = Refresh
common-like = Like
common-liked = Liked
common-unlike = Unlike
common-add-queue = Add to Queue
common-add-playlist = Add to Playlist
common-remove = Remove
common-delete = Delete
common-cancel = Cancel
common-close = Close
common-prev = Previous
common-next = Next
common-mute = Mute
common-mini = Mini
common-full = Full
common-confirm = Confirm
common-download = Download
common-pin = Pin
common-pinned = Pinned
common-copied = Copied { $text }
common-more-actions = More actions

## System tray
tray-show = Show Window
tray-hide = Hide to Tray
tray-to-mini = Switch to Mini Mode
tray-to-full = Switch to Full Mode
tray-show-lyrics = Show Desktop Lyrics
tray-hide-lyrics = Hide Desktop Lyrics
tray-lock-lyrics = Lock Desktop Lyrics (Click-Through)
tray-unlock-lyrics = Unlock Desktop Lyrics
tray-play = Play
tray-pause = Pause
tray-quit = Quit blm-rs

## Discover page
discover-title = Discover Music
discover-subtitle = Bilibili Hot & Original charts, Music Channel feed, and Music Zone — click to play
discover-tab-center-hot = Bilibili Hot Chart
discover-tab-center-orig = Original Chart
discover-tab-music-channel = Music Feed
discover-tab-zone = Music Zone
discover-period-badge = Issue #{ $period }
discover-prev-period = Older Issue
discover-next-period = Newer Issue
discover-personalized-badge = Personalized
discover-shuffle-feed = More Picks
discover-loading = Loading Bilibili music chart...
discover-empty-title = No Chart Data
discover-empty = Click Refresh or open Search to find tracks.

## Search page
search-title-empty = Search Music / Direct BV Lookup
search-subtitle-empty = Search by song or uploader, or paste a BV ID / Bilibili URL to inspect multi-part tracks
search-title-results = Results for "{ $query }"
search-subtitle-results = Page { $page } · { $count ->
    [one] { $count } result
   *[other] { $count } results
}
search-play-page = Play Page
search-quick-explore = Quick Explore:
search-history-title = Recent:
search-history-clear = Clear
search-loading = Searching Bilibili for "{ $query }"...
search-empty-title = Search Bilibili Music
search-empty = Type a keyword or paste a BV ID in the search bar above.
search-no-results-title = No Results Found
search-no-results = Try a different keyword or check the spelling.
search-prev-page = Prev Page
search-next-page = Next Page
search-page-badge = Page { $page }

## Video Detail page
video-loading = Loading Bilibili video parts...
video-empty-title = No Video Selected
video-empty = Click Parts on any item or paste a BV ID in Search.
video-artist-badge = Artist: { $artist }
video-pages-badge = { $count ->
    [one] { $count } Part
   *[other] { $count } Parts
}
video-pages-short = { $count }P
track-row-part = · P{ $page } { $part }
track-page-part = P{ $page } · { $part }
video-duration-label = Duration { $duration }
video-queue-all = Queue All
video-copy-bv = Copy BV
video-parts-heading = Parts ({ $count })

## Now Playing & Lyrics page
now-playing-empty-title = Nothing Playing Yet
now-playing-empty-desc = Explore Discover or search for a track to start listening.
now-playing-go-discover = Go to Discover
now-playing-loading-stream = Loading stream...
now-playing-view-parts = Parts
now-playing-copy-bv = Copy BV
now-playing-tab-lyrics = Lyrics
now-playing-lyric-loading = Auto-matching lyrics...
now-playing-lyric-not-found = No lyrics matched automatically
now-playing-lyric-manual-btn = Match
now-playing-lyric-full-btn = Full Text
now-playing-lyric-sync-btn = Synced
now-playing-lyric-search-placeholder = Search song title or artist for LRC...
now-playing-lyric-search-btn = Search
now-playing-lyric-no-candidates = No lyric matches found — try a shorter title
now-playing-lyric-matched-info = Lyrics: { $title } - { $artist } ({ $source })
now-playing-lyric-synced-tag = LRC
now-playing-lyric-plain-tag = Plain
now-playing-lyric-copy-all = Copy Lyrics
now-playing-lyric-copied = Copied all lyrics
now-playing-lyric-close-btn = Hide Lyrics
now-playing-lyric-closed = Lyrics hidden for this track
now-playing-lyric-enable-btn = Enable Lyrics
now-playing-lyric-offset-earlier = Shift lyrics 0.5s earlier
now-playing-lyric-offset-reset = Reset lyric time offset
now-playing-lyric-offset-later = Shift lyrics 0.5s later
now-playing-lyric-offset-step-back = -0.5
now-playing-lyric-offset-step-forward = +0.5
now-playing-lyric-offset-value = Offset { $seconds }s
now-playing-lyric-empty-err = Please enter a song title or artist before searching
now-playing-up-next-title = Queue Is Empty
now-playing-up-next-empty = Pick tracks from Discover or Search.

## Favorites page
favorites-subtitle = Saved locally for instant access
favorites-empty-title = No Liked Songs Yet
favorites-empty = Click the heart icon on any track to save it.

## Playlists page
playlists-title = Local Playlists
playlists-system-badge = System
playlists-subtitle = Liked Songs pinned at top; manage playlists, back up via JSON, or import public Bilibili favorites
playlists-import-json = Import JSON
playlists-export-json = Export JSON
playlists-import-dialog-title = Import Playlists JSON
playlists-export-dialog-title = Export Playlists JSON
playlists-new-placeholder = e.g. Focus, Anime OST
playlists-new-btn = New Playlist
playlists-rename-btn = Rename
playlists-delete-btn = Delete
playlists-bili-import-placeholder = Paste folder URL / fid / mlID / space URL...
playlists-bili-import-btn = Import Bili Folder
playlists-empty-title = No Playlists Yet
playlists-track-count = { $count ->
    [one] { $count } track
   *[other] { $count } tracks
}
playlists-play-btn = Play Playlist
playlists-bili-linked-badge = Synced · { $folder }
playlists-bili-pull-btn = Pull from Bili
playlists-bili-push-btn = Push to Bili
playlists-bili-unlink-btn = Unlink
playlists-bili-export-btn = Export to Bili
playlists-selected-empty-title = Empty Playlist
playlists-selected-empty = Click the folder+ button on any track to add it here.

## Bilibili Favorites page
bili-favs-title = Bilibili Favorites
bili-favs-subtitle = Browse or import public folders via URL, fid, mlID, or space UID without signing in
bili-favs-signin-private = Sign In for Private
bili-favs-refresh = Refresh
bili-favs-fetch-btn = Fetch / Import
bili-favs-loading-folders = Loading public favorite folders...
bili-favs-loading-own-folders = Loading your favorite folders...
bili-favs-my-folders = My Favorites
bili-favs-empty-title = No Favorite Folders Loaded
bili-favs-empty-hint = Import any public Bilibili folder without login, or sign in for private folders.
bili-favs-play-folder = Play Folder
bili-favs-save-local = Save as Local Playlist
bili-favs-save-sync = Sync as Playlist
bili-favs-loading-tracks = Loading folder tracks...
bili-favs-empty-folder = No playable tracks in this folder
bili-favs-load-more = Load More

## History page
history-title = Recently Played ({ $count })
history-clear = Clear History
history-empty-title = No Playback History
history-empty = Tracks you play will appear here.

## Downloads page
downloads-title = Downloads ({ $count })
downloads-subtitle = { $size } stored on disk
downloads-open-folder = Open Folder
downloads-reveal = Show in Folder
downloads-empty-title = No Downloads Yet
downloads-empty = Download a track to keep a local copy for offline playback.

## Queue page
queue-title = Play Queue ({ $count ->
    [one] { $count } track
   *[other] { $count } tracks
})
queue-mode-subtitle = Playback mode: { $mode }
queue-switch-mode = Mode: { $mode }
queue-clear = Clear Queue
queue-empty-title = Play Queue Is Empty
queue-empty = Play any song or playlist to populate the queue.

## Equalizer page
eq-title = 10-Band Real-Time Equalizer
eq-subtitle = Pure-Rust Biquad Peaking EQ applied live on decoded PCM audio
eq-enable = Enable EQ
eq-badge-on = ON
eq-reset = Reset
eq-presets-title = Presets
eq-bands-title = Band Gain (-12 dB to +12 dB)

## Settings page
settings-title = Settings
settings-language-title = Language / 语言
settings-appearance-title = Appearance
settings-dark-mode = Dark Mode
settings-theme-subtitle = Accent Color
settings-font-size-title = Font Size
settings-font-size-unit = px
settings-font-family-title = UI Font
settings-font-system-default = System Default
settings-font-browse-btn = Browse...
settings-font-dialog-title = Choose Font File
settings-font-saved-toast = Font saved — restart app to apply
settings-font-invalid-toast = Failed to load selected font
settings-close-action-title = When closing window
settings-close-action-ask = Ask every time
settings-close-action-tray = Minimize to tray
settings-close-action-quit = Quit app
settings-clean-titles = Clean track titles
settings-lyrics-enabled = Auto-match online lyrics
settings-storage-title = Audio & Storage
settings-quality-title = Audio Quality
settings-accel-cache-title = Cache
settings-cache-usage-unbounded = { $used } MB used
settings-data-file-label = Data Dir: { $path }
settings-open-data-dir = Open Data Folder
settings-clear-cache = Clear Cache
settings-download-dir-title = Downloads
settings-download-dir-label = Folder: { $path }
settings-download-dir-choose = Change Folder...
settings-download-dir-reset = Reset Default
settings-download-dir-open = Open Downloads
settings-download-dialog-title = Choose Music Download Folder
settings-shortcuts-title = Keyboard Shortcuts
settings-shortcuts-customize-title = Customize
settings-shortcuts-customize-hint = One action per line: action = key, key. Leave the keys empty to disable it.
settings-shortcuts-reset = Reset to Defaults
settings-shortcuts-err-syntax = Line { $line }: expected `action = key`
settings-shortcuts-err-unknown-action = Line { $line }: unknown action "{ $name }"
settings-shortcuts-err-unknown-key = Line { $line }: unknown key "{ $key }"
settings-shortcuts-err-taken = Line { $line }: "{ $key }" is already bound to "{ $other }"
settings-about-title = About blm-rs
settings-about-desc = Unofficial Bilibili Music desktop client (GPL-3.0-only)
settings-about-copyright = Copyright (C) 2026 blm-rs contributors
settings-about-license = Licensed under the GNU General Public License v3.0 only, with ABSOLUTELY NO WARRANTY.
settings-about-disclaimer = Unofficial third-party client; not affiliated with or endorsed by Bilibili. Bilibili and its logo are trademarks of their owner.
settings-about-source-btn = Source Code
settings-about-license-btn = View License
settings-about-version = Version { $version }
settings-about-check-update = Check for Updates
settings-update-checking = Checking...
settings-update-latest = You're up to date.
settings-update-available = New version { $version } is available.
settings-update-failed = Check failed: { $err }
settings-update-open = Download

## Shortcut descriptions & accessibility labels
shortcut-play-pause = Play / Pause
shortcut-prev-track = Previous Track
shortcut-next-track = Next Track
shortcut-toggle-mute = Mute / Unmute
shortcut-focus-search = Focus Search
shortcut-desktop-lyrics = Toggle Desktop Lyrics
shortcut-mini-mode = Toggle Mini Mode
shortcut-settings = Open Settings
shortcut-cycle-repeat = Cycle Repeat Mode
aria-progress = Playback Progress
aria-volume = Volume
aria-eq-band = Equalizer { $band }
eq-band-value = { $value } dB

## Player bar & mini mode
player-idle-hint = Pick any track to start playing
player-desktop-lyrics-idle = blm-rs · Nothing Playing
player-mini-title = Mini Player
player-mini-empty-title = Nothing Playing
player-mini-empty-hint = Click Full to browse tracks or playlists

## Modal dialogs
dialog-login-title = Sign In to Bilibili
dialog-login-tab-qr = QR Code (Recommended)
dialog-login-tab-cookie = Advanced: Cookie
dialog-login-qr-tip = Scan with the Bilibili mobile app — no Cookie needed
dialog-login-qr-oauth-note = Bilibili does not offer OAuth to third-party desktop apps; QR scan uses Bilibili's web sign-in endpoint, and your password never passes through blm-rs.
dialog-login-refresh-qr = Refresh QR
dialog-login-cookie-heading = Paste browser session info (Cookie, cURL, JSON, or bare SESSDATA):
dialog-login-cookie-steps =
    Recommended: use QR Code instead. If QR is unavailable, open Bilibili in your browser, right-click any network request in DevTools -> Copy as cURL (or copy SESSDATA), and paste below:
dialog-login-open-browser = Open Bilibili Login in Browser
dialog-login-cookie-placeholder = Paste cURL, Cookie header, JSON export, or SESSDATA...
dialog-login-verify-btn = Verify & Sign In

dialog-playlist-title = Add to Playlist
dialog-playlist-track-label = Track: { $title }
dialog-playlist-empty = No local playlists yet. Create one below:
dialog-playlist-item-label = { $name } ({ $count ->
    [one] { $count } track
   *[other] { $count } tracks
})
dialog-playlist-item-synced-label = { $name } ({ $count ->
    [one] { $count } track
   *[other] { $count } tracks
} · Bili Sync)
dialog-playlist-already-added = { $name } ({ $count ->
    [one] { $count } track
   *[other] { $count } tracks
} · Added)
dialog-playlist-already-added-synced = { $name } ({ $count ->
    [one] { $count } track
   *[other] { $count } tracks
} · Bili Sync · Added)
dialog-playlist-new-placeholder = New playlist name...
dialog-playlist-create-add = Create & Add
dialog-create-playlist-title = Create Playlist
dialog-create-playlist-desc = Enter a name for your new playlist:
dialog-create-playlist-empty-err = Please enter a playlist name first
dialog-rename-playlist-title = Rename Playlist
dialog-rename-playlist-desc = Enter a new name for this playlist:
dialog-delete-playlist-title = Delete Playlist?
dialog-delete-playlist-desc = Permanently delete "{ $name }"? This cannot be undone.
dialog-delete-download-title = Delete Download?
dialog-delete-download-desc = Delete "{ $name }" and remove its file from disk? This cannot be undone.
dialog-clear-history-title = Clear History?
dialog-clear-history-desc = Clear all { $count } history entries? This cannot be undone.
dialog-unlink-bili-title = Unlink Bilibili Folder?
dialog-unlink-bili-desc = Unlink "{ $name }" from its Bilibili favorite folder? Local tracks will be kept, but sync stops and the Bilibili folder is not deleted.
dialog-import-fav-title = Import Public Bilibili Favorite
dialog-import-fav-desc = Paste a folder URL, fid, or mlID to import directly, or a space URL / uid:<num> to browse public folders.
dialog-import-fav-empty-err = Please enter a favorite URL, fid, mlID, or UID
dialog-import-fav-busy = An import is already in progress
dialog-export-bili-title = Export Playlist to Bilibili Favorites
dialog-export-bili-desc = Export "{ $name }" ({ $count ->
    [one] { $count } track
   *[other] { $count } tracks
}) deduplicated into a Bilibili favorite folder
dialog-export-bili-need-login = Sign in to Bilibili first to create or update your favorite folders.
dialog-export-bili-login-btn = Sign In
dialog-export-bili-mode-new = New Folder
dialog-export-bili-mode-existing = Existing Folder
dialog-export-bili-folder-name = Bilibili Folder Name
dialog-export-bili-folder-placeholder = Enter a name for the new Bilibili folder...
dialog-export-bili-folder-empty-err = Please enter a folder name first
dialog-export-bili-private = Make folder private
dialog-export-bili-select-folder = Target Folder
dialog-export-bili-no-folders = No Bilibili favorite folders loaded yet
dialog-export-bili-loading-folders = Loading your Bilibili favorite folders…
dialog-export-bili-refresh-btn = Refresh
dialog-export-bili-select-err = Please choose a target favorite folder
dialog-export-bili-link-after = Link as a synced playlist afterwards (future edits sync to Bilibili)
dialog-export-bili-submit = Export
dialog-close-title = Close blm-rs
dialog-close-desc = Would you like to quit the app or minimize to the system tray to keep playing in the background?
dialog-close-remember = Remember my choice (can be changed in Settings)
dialog-close-minimize = Minimize to Tray
dialog-close-quit = Quit
dialog-period-title = Select Chart Issue
dialog-period-jump-placeholder = Enter issue # (e.g. 200) and press Enter...
dialog-period-jump-btn = Go
dialog-period-not-found = Issue number not found in this chart
dialog-period-all-years = All Years

## Toasts
toast-queued-parts = Queued { $count ->
    [one] { $count } part
   *[other] { $count } parts
}
toast-added-to-queue = Added to queue: { $title }
toast-already-in-queue = Track is already in queue
toast-removed-from-playlist = Removed from playlist
toast-repeat-mode = Playback mode: { $mode }
toast-removed-favorite = Removed from Liked Songs
toast-added-favorite = Liked: { $title }
toast-playlist-created = Created playlist "{ $name }"
toast-playlist-renamed = Renamed playlist to "{ $name }"
toast-playlist-deleted = Playlist deleted
toast-search-empty = Please enter a keyword or paste a BV link
toast-download-started = Downloading "{ $title }"...
toast-download-done = Downloaded: { $file } ({ $quality })
toast-download-failed = Download failed: { $err }
toast-download-cancelled = Download cancelled
toast-download-deleted = Deleted: { $file }
toast-download-delete-failed = Failed to delete download: { $err }
toast-added-to-playlist = Added to "{ $name }"
toast-already-in-playlist = Track is already in this playlist
toast-exported-playlists = Exported { $count ->
    [one] { $count } playlist
   *[other] { $count } playlists
} to { $path }
toast-imported-playlists = Imported { $count ->
    [one] { $count } local playlist
   *[other] { $count } local playlists
}
toast-corrupt-backup = Data file { $file } was corrupt; original backed up to { $backup }
toast-corrupt-unbacked = Data file { $file } was corrupt and could not be backed up; defaults loaded
toast-auth-decrypt-failed = Could not decrypt saved credentials in { $file } on this PC or Windows account; please sign in again (original file preserved)
toast-auth-keyring-unavailable = System keyring is unavailable; saved sign-in credentials remain in a private file readable only by your user
toast-auth-keyring-corrupt = Saved sign-in credentials in the system keyring could not be read; please sign in again
toast-logged-out = Signed out of Bilibili
toast-login-success = Signed in to Bilibili!
toast-cookie-login-success = Signed in via Cookie — welcome { $name }!
toast-history-cleared = Playback history cleared
toast-queue-cleared = Play queue cleared
toast-cache-cleared = Cleared cover, stream metadata, and lyric caches
toast-fav-imported = Imported public folder "{ $title }" ({ $count ->
    [one] { $count } track
   *[other] { $count } tracks
})
toast-fav-importing = Importing public folder { $id }...
toast-fav-importing-own = Importing your favorite folder { $id }...
toast-fav-loading-uid = Loading public folders for UID { $mid }...
toast-fav-invalid-input = Unrecognized URL or ID: paste a Bilibili folder URL, fid, mlID, or space URL
toast-bili-sync-need-login = Sign in to Bilibili to sync edits to this linked folder
toast-bili-deal-added = Added track to linked Bilibili folder
toast-bili-deal-removed = Removed track from linked Bilibili folder
toast-bili-sync-pull-done = Synced "{ $name }" from Bilibili ({ $count ->
    [one] { $count } track
   *[other] { $count } tracks
})
toast-bili-unlinked = Unlinked playlist from Bilibili folder
toast-bili-sync-busy = Another Bilibili sync is still in progress
toast-bili-export-started = Exporting "{ $name }" to Bilibili favorites...
toast-bili-export-done = Exported "{ $name }" to "{ $folder }" ({ $synced ->
    [one] { $synced } track
   *[other] { $synced } tracks
})
toast-bili-export-partial = Exported "{ $name }" to "{ $folder }": { $synced } succeeded, { $failed } failed

## Status & Audio Quality
status-qr-fetching = Generating Bilibili QR code...
status-qr-waiting = Scan the QR code with the Bilibili mobile app
status-qr-scanned = Scanned! Confirm login on your phone
status-qr-expired = QR code expired — click Refresh
status-cookie-empty = Please paste a SESSDATA value or Cookie string first
status-cookie-verifying = Verifying Bilibili Cookie...
quality-highest = Highest (Lossless)
quality-high = High (192k AAC)
quality-standard = Standard (132k)
quality-low = Low (64k)
quality-local = Local file

## Lyric Sources, Quick Search & File Filters
lyric-source-lrclib = LRCLIB
lyric-source-netease = NetEase
player-desktop-lyrics-window-title = blm-rs Lyrics
settings-font-filter = Font Files
file-filter-json = JSON Files
search-quick-tag-0 = Jay Chou Live
search-quick-tag-1 = Anime OST
search-quick-tag-2 = VOCALOID
search-quick-tag-3 = Acoustic Cover
search-quick-tag-4 = Instrumental
search-quick-tag-5 = YOASOBI
search-quick-tag-6 = Lo-Fi Chill

## Fallback Metadata
common-unknown-artist = Unknown Artist
bili-default-fav-folder = Default Favorites
bili-fav-fallback-title = Bilibili Folder { $id }
bili-default-user = Bilibili User
play-count = { $unit ->
    [million] { $value }M plays
    [thousand] { $value }K plays
   *[exact] { $count ->
        [one] 1 play
       *[other] { $count } plays
    }
}

## Error Messages
err-resolve-audio-part = Could not resolve audio stream for this video (it may be unavailable or require sign-in)
err-lyric-empty-candidate = Selected lyric candidate has no available lyrics
err-lyric-netease-empty = NetEase returned no lyrics for this track
err-audio-chunk-fetch = Failed to fetch audio segment
err-audio-stream-too-large = This track is too large to stream without range support
err-audio-chunk-empty = Received empty audio segment
err-audio-cdn-http = Audio CDN returned HTTP { $status }
err-audio-probe = Failed to probe audio container: { $err }
err-audio-no-track = No decodable audio track found in stream
err-audio-decoder = Failed to initialize audio decoder: { $err }
err-audio-device-init = Failed to initialize audio output device: { $err }
err-audio-first-chunk-empty = First audio stream chunk was empty
err-audio-stream-too-small = Audio stream too small ({ $bytes } bytes)
err-audio-stream-failed = Failed to stream Bilibili audio: { $err }
err-audio-no-url = No playable audio stream URL available
err-audio-stream-cancelled = Audio stream cancelled
err-audio-open-file = Failed to open local audio file: { $path }
err-audio-range-read-timeout = Timed out reading audio data
err-audio-range-invalid = Audio server returned an unexpected byte range
err-audio-connect-timeout = Timed out connecting to audio server
err-audio-bootstrap-timeout = Timed out waiting for audio stream
err-audio-read-timeout = Timed out reading audio stream
err-audio-output-disconnected = Audio output device disconnected
err-audio-demux-reset-loop = Audio demuxer reset loop
err-audio-decoder-reset-loop = Audio decoder reset loop
err-audio-thread-stopped = Audio playback thread is not available
err-download-dir-create = Failed to create download directory
err-download-file-save = Failed to save downloaded file
err-download-failed = Audio download failed: { $err }
err-download-cancelled = Download cancelled
err-bili-chart-periods-empty = Could not load Bilibili chart issue list
err-bili-search = Bilibili search failed ({ $code }): { $msg }
err-bili-short-url = Could not resolve BV/AV ID from short link: { $url }
err-bili-chart-fetch = Failed to load Bilibili chart ({ $code }): { $msg }
err-bili-chart-empty = No playable tracks found in this chart issue
err-bili-channel-fetch = Failed to load Music Channel feed ({ $code }): { $msg }
err-bili-channel-empty = Music Channel feed returned no tracks
err-bili-video-detail = Failed to load video details ({ $code }): { $msg }
err-bili-playurl = Failed to load audio stream ({ $code }): { $msg }
err-bili-no-audio-stream = No playable audio stream returned (sign-in or VIP may be required)
err-bili-legacy-multi-segment = Multi-segment legacy audio streams are not supported
err-bili-fav-folders = Failed to load favorite folders ({ $code }): { $msg }
err-bili-fav-tracks = Failed to load folder tracks ({ $code }): { $msg }
err-bili-missing-csrf = Missing bili_jct CSRF cookie — please sign in again
err-bili-fav-create = Failed to create Bilibili folder ({ $code }): { $msg }
err-bili-fav-create-empty = Failed to create Bilibili folder: empty folder ID returned
err-bili-fav-deal = Failed to update Bilibili folder ({ $code }): { $msg }
err-bili-public-fav = Failed to load public folder ({ $code }): { $msg } (make sure the folder is public)
err-bili-public-fav-empty = No playable public videos found in this folder
err-bili-qr-generate = Failed to generate login QR code ({ $code })
err-bili-qr-status = Unexpected QR login status ({ $code })
err-bili-cookie-invalid = Cookie is invalid or expired — check that SESSDATA is complete
err-bili-cookie-missing-sessdata = SESSDATA not found — paste SESSDATA or a Cookie containing SESSDATA=...
err-bili-client-init = Failed to initialize HTTP client: { $err }
err-bili-request-failed = Bilibili request failed: { $err }
err-bili-response-failed = Failed to read response from Bilibili: { $err }
err-bili-http = Bilibili returned HTTP { $status }
err-hot-words-request = Failed to fetch music hot search words: { $err }
err-hot-words-http = Music hot search endpoint returned HTTP { $status }
err-hot-words-invalid = Invalid music hot search response JSON: { $err }
err-hot-words-code = Music hot search API failed ({ $code }): { $msg }
err-bili-nav-request = Failed to fetch Bilibili user info: { $err }
err-bili-nav-http = Bilibili user info returned HTTP { $status }
err-bili-nav-invalid = Invalid Bilibili user info JSON: { $err }
err-bili-nav-api = Bilibili user info API failed ({ $code }): { $msg }
err-bili-wbi-missing = Failed to obtain WBI signing keys from Bilibili
err-bili-missing-data = Bilibili response is missing data
err-bili-qr-request = Failed to request login QR code: { $err }
err-bili-qr-http = QR code request returned HTTP { $status }
err-bili-qr-invalid = Invalid QR code response JSON: { $err }
err-bili-qr-missing-url = QR code response is missing the login URL
err-bili-qr-missing-key = QR code response is missing qrcode_key
err-bili-qr-poll-request = Failed to poll login QR status: { $err }
err-bili-qr-poll-http = QR status poll returned HTTP { $status }
err-bili-qr-poll-invalid = Invalid QR status response JSON: { $err }
err-bili-qr-render = Failed to render login QR code: { $err }
bili-unknown-error = Unknown error
err-lyric-lrclib-request = LRCLIB request failed: { $err }
err-lyric-lrclib-http = LRCLIB returned HTTP { $status }
err-lyric-lrclib-invalid = Invalid LRCLIB response JSON: { $err }
err-lyric-netease-request = NetEase request failed: { $err }
err-lyric-netease-http = NetEase returned HTTP { $status }
err-lyric-netease-invalid = Invalid NetEase response JSON: { $err }
err-lyric-netease-code = NetEase returned error code { $code }
err-lyric-response-too-large = Lyric response exceeded the size limit
err-playlist-write = Failed to write exported playlist file
err-playlist-read = Failed to read playlist file
err-playlist-parse = Failed to parse playlist JSON file

## Review Follow-ups
common-unmute = Unmute
common-retry = Retry
search-error-title = Search Failed
search-error-desc = Check your network connection and try again.
video-error-title = Failed to Load Video
video-error-desc = Check your network connection and try again.
dialog-clear-queue-title = Clear Queue?
dialog-clear-queue-desc = Remove all { $count } tracks from the queue? This cannot be undone.
dialog-logout-title = Sign Out?
dialog-logout-desc = Sign out of "{ $name }" and clear account-scoped data?
dialog-remove-linked-track-title = Remove track from Bilibili folder?
dialog-remove-linked-track-desc = "{ $name }" will also be removed from the linked Bilibili favorite folder.
