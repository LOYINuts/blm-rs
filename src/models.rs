//! Pure domain types and parsing helpers shared across storage, state, and UI layers.

use crate::audio::eq::EqConfig;
use crate::i18n::AppLanguage;
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

static TAG_RE: OnceLock<regex::Regex> = OnceLock::new();
static ENTITY_RE: OnceLock<regex::Regex> = OnceLock::new();
static NOISE_RE: OnceLock<regex::Regex> = OnceLock::new();

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Track {
    pub bvid: String,
    pub aid: u64,
    pub cid: u64,
    pub page: u32,
    pub title: String,
    pub raw_title: String,
    pub artist: String,
    pub artist_mid: u64,
    pub cover_url: String,
    pub duration_secs: u64,
    pub part_title: Option<String>,
}

impl Track {
    #[must_use]
    pub fn unique_key(&self) -> String {
        if self.cid > 0 {
            format!("{}:{}", self.bvid, self.cid)
        } else {
            format!("{}:p{}", self.bvid, self.page)
        }
    }

    #[must_use]
    pub fn display_title(&self, clean: bool) -> &str {
        if clean { &self.title } else { &self.raw_title }
    }

    /// Zero-allocation identity check that matches the same video/part across unresolved
    /// (`cid == 0`) and resolved (`cid > 0`) track states so tracks aren't duplicated in the
    /// queue.
    #[must_use]
    pub fn same_item(&self, other: &Self) -> bool {
        same_item_fields(
            &self.bvid,
            self.cid,
            self.page,
            &other.bvid,
            other.cid,
            other.page,
        )
    }
}

#[must_use]
pub(crate) fn same_item_fields(
    bvid_a: &str,
    cid_a: u64,
    page_a: u32,
    bvid_b: &str,
    cid_b: u64,
    page_b: u32,
) -> bool {
    if !bvid_a.eq_ignore_ascii_case(bvid_b) {
        return false;
    }
    if cid_a > 0 && cid_b > 0 {
        cid_a == cid_b
    } else {
        page_a.max(1) == page_b.max(1)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VideoPage {
    pub cid: u64,
    pub page: u32,
    pub part: String,
    pub duration_secs: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VideoDetail {
    pub bvid: String,
    pub aid: u64,
    pub title: String,
    pub desc: String,
    pub artist: String,
    pub artist_mid: u64,
    pub cover_url: String,
    pub duration_secs: u64,
    pub pages: Vec<VideoPage>,
}

impl VideoDetail {
    #[must_use]
    pub fn to_tracks(&self) -> Vec<Track> {
        let multi = self.pages.len() > 1;
        let base_clean = clean_music_title(&self.title);
        self.pages
            .iter()
            .map(|p| {
                let raw = if multi && !p.part.trim().is_empty() {
                    format!("{} - P{} {}", self.title, p.page, p.part.trim())
                } else {
                    self.title.clone()
                };
                let cleaned = if multi && !p.part.trim().is_empty() {
                    clean_music_title(p.part.trim())
                } else {
                    base_clean.clone()
                };
                Track {
                    bvid: self.bvid.clone(),
                    aid: self.aid,
                    cid: p.cid,
                    page: p.page,
                    title: if cleaned.is_empty() {
                        base_clean.clone()
                    } else {
                        cleaned
                    },
                    raw_title: raw,
                    artist: self.artist.clone(),
                    artist_mid: self.artist_mid,
                    cover_url: self.cover_url.clone(),
                    duration_secs: if p.duration_secs > 0 {
                        p.duration_secs
                    } else {
                        self.duration_secs
                    },
                    part_title: if multi && !p.part.trim().is_empty() {
                        Some(p.part.trim().to_string())
                    } else {
                        None
                    },
                }
            })
            .collect()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchItem {
    pub bvid: String,
    pub aid: u64,
    #[serde(default)]
    pub cid: u64,
    pub title: String,
    pub raw_title: String,
    pub artist: String,
    pub artist_mid: u64,
    pub cover_url: String,
    pub duration_secs: u64,
    pub play_count: u64,
}

impl SearchItem {
    #[must_use]
    pub fn to_placeholder_track(&self) -> Track {
        Track {
            bvid: self.bvid.clone(),
            aid: self.aid,
            cid: self.cid,
            page: 1,
            title: self.title.clone(),
            raw_title: self.raw_title.clone(),
            artist: self.artist.clone(),
            artist_mid: self.artist_mid,
            cover_url: self.cover_url.clone(),
            duration_secs: self.duration_secs,
            part_title: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChartPeriod {
    pub list_id: u64,
    pub period: u32,
    pub publish_time: u64,
    pub year: u16,
}

impl ChartPeriod {
    /// Returns `(year, month, day)` in UTC+8 (Bilibili China Standard Time).
    pub fn date_ymd(self) -> Option<(i32, u32, u32)> {
        if self.publish_time == 0 {
            return None;
        }
        let secs = self.publish_time.saturating_add(8 * 3600);
        let (year, month, day) = civil_from_days((secs / 86_400) as i64);
        Some((year as i32, month, day))
    }

    #[must_use]
    pub fn display_year(self) -> u16 {
        if self.year > 0 {
            self.year
        } else {
            self.date_ymd().map(|(y, _, _)| y as u16).unwrap_or(0)
        }
    }

    pub fn format_month_day(self) -> Option<String> {
        let (_, m, d) = self.date_ymd()?;
        Some(format!("{m:02}-{d:02}"))
    }
}

/// Converts days since the Unix epoch into a proleptic Gregorian `(year, month, day)`.
#[must_use]
pub(crate) fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if month <= 2 { y + 1 } else { y }, month, day)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FavFolder {
    pub id: u64,
    pub title: String,
    pub media_count: u32,
    pub cover_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Playlist {
    pub id: String,
    pub name: String,
    pub tracks: Vec<Track>,
    pub created_at: u64,
    #[serde(default)]
    pub linked_fav_id: Option<u64>,
}

impl Playlist {
    #[must_use]
    pub fn contains_bvid(&self, bvid: &str) -> bool {
        !bvid.is_empty()
            && self
                .tracks
                .iter()
                .any(|t| t.bvid.eq_ignore_ascii_case(bvid))
    }
}

/// A track that has been downloaded to the local downloads directory.
///
/// Persisted alongside the library so the Downloads page can list, replay, reveal and
/// delete files without re-querying the network. All fields except the file metadata are
/// a snapshot of the source [`Track`]; `to_track()` reconstructs a playable track.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DownloadRecord {
    /// Stable identity, mirrors [`Track::unique_key`] at download time.
    pub key: String,
    pub bvid: String,
    pub aid: u64,
    pub cid: u64,
    pub page: u32,
    pub title: String,
    pub raw_title: String,
    pub artist: String,
    pub artist_mid: u64,
    pub cover_url: String,
    pub duration_secs: u64,
    #[serde(default)]
    pub part_title: Option<String>,
    pub file_name: String,
    pub file_path: String,
    #[serde(default)]
    pub quality_label: String,
    #[serde(default)]
    pub size_bytes: u64,
    #[serde(default)]
    pub downloaded_at: u64,
}

impl DownloadRecord {
    #[must_use]
    pub fn to_track(&self) -> Track {
        Track {
            bvid: self.bvid.clone(),
            aid: self.aid,
            cid: self.cid,
            page: self.page,
            title: self.title.clone(),
            raw_title: self.raw_title.clone(),
            artist: self.artist.clone(),
            artist_mid: self.artist_mid,
            cover_url: self.cover_url.clone(),
            duration_secs: self.duration_secs,
            part_title: self.part_title.clone(),
        }
    }

    /// Whether this record corresponds to the same video/part as `track`.
    ///
    /// Mirrors [`Track::same_item`] without allocating a temporary [`Track`].
    #[must_use]
    pub fn matches_track(&self, track: &Track) -> bool {
        same_item_fields(
            &self.bvid,
            self.cid,
            self.page,
            &track.bvid,
            track.cid,
            track.page,
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BiliUser {
    pub mid: u64,
    pub uname: String,
    pub face: String,
    pub is_vip: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
pub enum RepeatMode {
    #[default]
    ListLoop,
    SingleLoop,
    Shuffle,
    Sequential,
}

impl RepeatMode {
    #[must_use]
    pub fn next(self) -> Self {
        match self {
            Self::ListLoop => Self::SingleLoop,
            Self::SingleLoop => Self::Shuffle,
            Self::Shuffle => Self::Sequential,
            Self::Sequential => Self::ListLoop,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
pub enum ThemePreset {
    #[default]
    Classic,
    Monochrome,
    Emerald,
    Amber,
    Violet,
    BiliPink,
}

impl ThemePreset {
    #[must_use]
    pub fn all() -> &'static [Self] {
        &[
            Self::Classic,
            Self::Monochrome,
            Self::Emerald,
            Self::Amber,
            Self::Violet,
            Self::BiliPink,
        ]
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash, Default)]
pub enum AudioQuality {
    #[default]
    Highest,
    High,
    Standard,
    Low,
}

impl AudioQuality {
    #[must_use]
    pub fn all() -> &'static [Self] {
        &[Self::Highest, Self::High, Self::Standard, Self::Low]
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
pub enum CloseAction {
    #[default]
    Ask,
    MinimizeToTray,
    Quit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DiscoverSource {
    #[default]
    CenterHot,
    CenterOriginal,
    MusicChannel,
    ZoneRanking,
}

fn default_true() -> bool {
    true
}

fn default_volume() -> f32 {
    0.8
}

fn default_text_scale() -> f32 {
    1.0
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    #[serde(default = "default_volume")]
    pub volume: f32,
    #[serde(default)]
    pub repeat_mode: RepeatMode,
    #[serde(default = "default_true")]
    pub dark_mode: bool,
    #[serde(default)]
    pub theme_preset: ThemePreset,
    #[serde(default)]
    pub language: AppLanguage,
    #[serde(default = "default_true")]
    pub clean_titles: bool,
    #[serde(default)]
    pub audio_quality: AudioQuality,
    #[serde(default)]
    pub download_dir: Option<String>,
    #[serde(default)]
    pub font_family: Option<String>,
    #[serde(default = "default_text_scale")]
    pub text_scale: f32,
    #[serde(default = "default_true")]
    pub lyrics_enabled: bool,
    #[serde(default)]
    pub close_action: CloseAction,
    /// User keymap overrides in CPUI's `action = key, key` text form; empty means defaults.
    #[serde(default)]
    pub keymap_overrides: String,
    /// Recently submitted search queries, most recent first (capped in `submit_search`).
    #[serde(default)]
    pub search_history: Vec<String>,
    #[serde(default)]
    pub eq: EqConfig,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            volume: 0.8,
            repeat_mode: RepeatMode::ListLoop,
            dark_mode: true,
            theme_preset: ThemePreset::Classic,
            language: AppLanguage::System,
            clean_titles: true,
            audio_quality: AudioQuality::Highest,
            download_dir: None,
            font_family: None,
            text_scale: 1.0,
            lyrics_enabled: true,
            close_action: CloseAction::Ask,
            keymap_overrides: String::new(),
            search_history: Vec::new(),
            eq: EqConfig::default(),
        }
    }
}

#[must_use]
pub fn normalize_url(url: &str) -> String {
    let trimmed = url.trim();
    if trimmed.starts_with("//") {
        format!("https:{trimmed}")
    } else if trimmed.len() >= 7 && trimmed.as_bytes()[..7].eq_ignore_ascii_case(b"http://") {
        format!("https://{}", &trimmed[7..])
    } else {
        trimmed.to_string()
    }
}

/// Returns whether `url` is an HTTPS cover URL on an allowed Bilibili image CDN host.
///
/// Rejects non-HTTPS schemes, credentials, non-default ports, whitespace/control characters,
/// and look-alike or unrelated hosts so persisted or imported URLs cannot drive the cover
/// downloader toward arbitrary network targets. Uses the same URL parser as `reqwest` so host
/// checks cannot diverge from what the HTTP client actually connects to.
#[must_use]
pub fn is_allowed_cover_url(url: &str) -> bool {
    if url.is_empty() || url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    let Ok(parsed) = reqwest::Url::parse(url) else {
        return false;
    };
    if parsed.scheme() != "https"
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || matches!(parsed.port(), Some(port) if port != 443)
    {
        return false;
    }
    let Some(host) = parsed.host_str() else {
        return false;
    };
    is_allowed_cover_host(host)
}

/// Whether `host` is on the cover-image CDN allowlist (`hdslb.com` / `biliimg.com` and any
/// subdomain), tolerating a trailing root dot and case differences.
#[must_use]
pub fn is_allowed_cover_host(host: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    host == "hdslb.com"
        || host.ends_with(".hdslb.com")
        || host == "biliimg.com"
        || host.ends_with(".biliimg.com")
}

/// Normalizes a cover URL and clears it when it is not on the allowed cover CDN allowlist.
#[must_use]
pub fn sanitize_cover_url(url: &str) -> String {
    let normalized = normalize_url(url);
    if is_allowed_cover_url(&normalized) {
        normalized
    } else {
        String::new()
    }
}

#[must_use]
pub fn strip_html_tags(input: &str) -> String {
    let no_tags = TAG_RE
        .get_or_init(|| regex::Regex::new(r"<[^>]+>").expect("valid tag regex"))
        .replace_all(input, "");
    if !no_tags.contains('&') {
        return no_tags.trim().to_string();
    }
    let entity_re = ENTITY_RE.get_or_init(|| {
        regex::Regex::new(r"(?i)&(amp|lt|gt|quot|apos|nbsp|#\d+|#x[0-9a-f]+);")
            .expect("valid entity regex")
    });
    // Decode entities in a single pass so `&amp;lt;` becomes `&lt;`, not `<`.
    entity_re
        .replace_all(&no_tags, |caps: &regex::Captures<'_>| {
            let name = caps[1].to_ascii_lowercase();
            match name.as_str() {
                "amp" => "&".to_string(),
                "lt" => "<".to_string(),
                "gt" => ">".to_string(),
                "quot" => "\"".to_string(),
                "apos" => "'".to_string(),
                "nbsp" => " ".to_string(),
                other if other.starts_with("#x") => u32::from_str_radix(&other[2..], 16)
                    .ok()
                    .and_then(char::from_u32)
                    .filter(|c| !c.is_control())
                    .map_or_else(|| caps[0].to_string(), |c| c.to_string()),
                other if other.starts_with('#') => other[1..]
                    .parse::<u32>()
                    .ok()
                    .and_then(char::from_u32)
                    .filter(|c| !c.is_control())
                    .map_or_else(|| caps[0].to_string(), |c| c.to_string()),
                _ => caps[0].to_string(),
            }
        })
        .trim()
        .to_string()
}

pub(crate) fn push_collapsed_whitespace(out: &mut String, s: &str) {
    for word in s.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
}

#[must_use]
pub fn clean_music_title(raw: &str) -> String {
    let text = strip_html_tags(raw);
    let re = NOISE_RE.get_or_init(|| {
        regex::Regex::new(concat!(
            r"(?i)(【[^】]*(4K|HD|Hi-Res|无损|MV|Live|现场|官方|双语|字幕|歌词|纯享|",
            r"高音质|杜比|60帧|1080P|伴奏|翻唱|Cover)[^】]*】|",
            r"\[[^\]]*(4K|HD|Hi-Res|MV|Live|Official|Music Video|Lyric|Audio|FLAC|Cover)",
            r"[^\]]*\])"
        ))
        .expect("valid music noise regex")
    });
    let cleaned = re.replace_all(&text, " ");
    let mut collapsed = String::with_capacity(cleaned.len());
    push_collapsed_whitespace(&mut collapsed, &cleaned);
    if collapsed.is_empty() {
        text
    } else {
        collapsed
    }
}

#[must_use]
pub fn parse_duration_str(s: &str) -> u64 {
    let mut values = [0u64; 3];
    let mut count = 0;
    for part in s.trim().split(':') {
        let Ok(value) = part.trim().parse::<u64>() else {
            return 0;
        };
        if count == values.len() {
            return 0;
        }
        values[count] = value;
        count += 1;
    }
    match count {
        0 => 0,
        1 => values[0],
        2 => values[0].saturating_mul(60).saturating_add(values[1]),
        3 => values[0]
            .saturating_mul(3600)
            .saturating_add(values[1].saturating_mul(60))
            .saturating_add(values[2]),
        _ => 0,
    }
}

/// Zero-allocation duration formatter (`MM:SS` or `H:MM:SS`) for CPUI `ui.text(...)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DisplayDuration(pub u64);

impl std::fmt::Display for DisplayDuration {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let h = self.0 / 3600;
        let m = (self.0 % 3600) / 60;
        let s = self.0 % 60;
        if h > 0 {
            write!(f, "{h}:{m:02}:{s:02}")
        } else {
            write!(f, "{m:02}:{s:02}")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_cover_url_allowlist() {
        assert!(is_allowed_cover_url(
            "https://i0.hdslb.com/bfs/archive/a.jpg"
        ));
        assert!(is_allowed_cover_url(
            "https://i1.hdslb.com:443/bfs/archive/a.jpg@200w.webp?x=1"
        ));
        assert!(is_allowed_cover_url("https://hdslb.com/a.jpg"));
        assert!(is_allowed_cover_url("https://i0.biliimg.com/a.jpg"));
        assert!(is_allowed_cover_url("https://I0.HDSLB.COM/a.jpg"));

        assert!(!is_allowed_cover_url("http://i0.hdslb.com/a.jpg"));
        assert!(!is_allowed_cover_url("https://evil.com/a.jpg"));
        assert!(!is_allowed_cover_url("https://i0.hdslb.com.evil.com/a.jpg"));
        assert!(!is_allowed_cover_url("https://evil-hdslb.com/a.jpg"));
        assert!(!is_allowed_cover_url(
            "https://evil.com\\i0.hdslb.com/a.jpg"
        ));
        assert!(!is_allowed_cover_url(
            "https://evil.com%5ci0.hdslb.com/a.jpg"
        ));
        assert!(!is_allowed_cover_url("https://user@i0.hdslb.com/a.jpg"));
        assert!(!is_allowed_cover_url("https://i0.hdslb.com:8443/a.jpg"));
        assert!(!is_allowed_cover_url("https://127.0.0.1/a.jpg"));
        assert!(!is_allowed_cover_url("https://[::1]/a.jpg"));
        assert!(!is_allowed_cover_url("file:///etc/passwd"));
        assert!(!is_allowed_cover_url("https://i0.hdslb.com/a b.jpg"));
        assert!(!is_allowed_cover_url(""));
    }

    #[test]
    fn test_sanitize_cover_url_normalizes_and_filters() {
        assert_eq!(
            sanitize_cover_url("//i0.hdslb.com/a.jpg"),
            "https://i0.hdslb.com/a.jpg"
        );
        assert_eq!(
            sanitize_cover_url("http://i0.hdslb.com/a.jpg"),
            "https://i0.hdslb.com/a.jpg"
        );
        assert_eq!(sanitize_cover_url("https://example.com/a.jpg"), "");
        assert_eq!(sanitize_cover_url(""), "");
    }

    #[test]
    fn test_strip_html_and_clean_title() {
        let raw = "【4K无损MV】<em class=\"keyword\">周杰伦</em> - 晴天 [Official Music Video]";
        assert_eq!(
            strip_html_tags(raw),
            "【4K无损MV】周杰伦 - 晴天 [Official Music Video]"
        );
        assert_eq!(clean_music_title(raw), "周杰伦 - 晴天");
        // Entities decode once only and nbsp becomes a regular space.
        assert_eq!(strip_html_tags("a &amp;lt; b&nbsp;c"), "a &lt; b c");
        assert_eq!(
            strip_html_tags("<b>x</b> &quot;q&quot; &#39;s&#39;"),
            "x \"q\" 's'"
        );
        // Hex numeric entities decode; unknown or malformed entities stay literal.
        assert_eq!(
            strip_html_tags("&#x4E2D;&#x6587;&#X41;&amp;bogus;&#;"),
            "中文A&bogus;&#;"
        );
        // Control-character numeric entities stay literal instead of injecting NUL/newlines.
        assert_eq!(strip_html_tags("a&#0;b&#10;c"), "a&#0;b&#10;c");
    }

    #[test]
    fn test_parse_and_format_duration() {
        assert_eq!(parse_duration_str("04:32"), 272);
        assert_eq!(parse_duration_str("1:02:15"), 3735);
        assert_eq!(parse_duration_str("90"), 90);
        assert_eq!(parse_duration_str("1:xx:30"), 0);
        assert_eq!(parse_duration_str("1:2:3:4"), 0);
        assert_eq!(parse_duration_str(""), 0);
        assert_eq!(parse_duration_str("99999999999999999999"), 0);
        assert_eq!(
            parse_duration_str("18446744073709551615:00"),
            u64::MAX.saturating_mul(60)
        );
        assert_eq!(DisplayDuration(272).to_string(), "04:32");
        assert_eq!(DisplayDuration(3735).to_string(), "1:02:15");
    }

    #[test]
    fn test_chart_period_date_formatting() {
        // 2022-12-30 18:00:00 UTC+8 = 1672394400
        let p = ChartPeriod {
            list_id: 38,
            period: 29,
            publish_time: 1_672_394_400,
            year: 2022,
        };
        assert_eq!(p.date_ymd(), Some((2022, 12, 30)));
        assert_eq!(p.format_month_day().as_deref(), Some("12-30"));
        assert_eq!(p.display_year(), 2022);
    }

    #[test]
    fn test_playlist_contains_bvid_case_insensitive() {
        let pl = Playlist {
            id: "pl_1".to_string(),
            name: "test".to_string(),
            tracks: vec![Track {
                bvid: "BV1GJ411x7h7".to_string(),
                aid: 1,
                cid: 0,
                page: 1,
                title: "A".to_string(),
                raw_title: "A".to_string(),
                artist: "B".to_string(),
                artist_mid: 0,
                cover_url: String::new(),
                duration_secs: 10,
                part_title: None,
            }],
            created_at: 0,
            linked_fav_id: None,
        };
        assert!(pl.contains_bvid("BV1GJ411x7h7"));
        assert!(pl.contains_bvid("bv1gj411x7h7"));
        assert!(!pl.contains_bvid("BV1other00000"));

        // Older library.json without `linked_fav_id` must deserialize seamlessly
        let legacy_json = r#"{"id":"p1","name":"legacy","tracks":[],"created_at":1}"#;
        let legacy: Playlist = serde_json::from_str(legacy_json).expect("legacy playlist json");
        assert_eq!(legacy.linked_fav_id, None);
    }

    #[test]
    fn test_track_same_item_across_cid_resolution() {
        let placeholder = Track {
            bvid: "BV1GJ411x7h7".to_string(),
            aid: 1,
            cid: 0,
            page: 1,
            title: "Song".to_string(),
            raw_title: "Song".to_string(),
            artist: "Artist".to_string(),
            artist_mid: 0,
            cover_url: String::new(),
            duration_secs: 180,
            part_title: None,
        };
        let mut resolved = placeholder.clone();
        resolved.cid = 987654;
        assert!(placeholder.same_item(&resolved));
        assert!(resolved.same_item(&placeholder));

        let mut part2 = resolved.clone();
        part2.cid = 987655;
        part2.page = 2;
        assert!(!resolved.same_item(&part2));
        assert!(!placeholder.same_item(&part2));
    }

    #[test]
    fn test_download_record_roundtrip_and_match() {
        let record = DownloadRecord {
            key: "BV1GJ411x7h7:987654".to_string(),
            bvid: "BV1GJ411x7h7".to_string(),
            aid: 1,
            cid: 987654,
            page: 1,
            title: "Song".to_string(),
            raw_title: "Song - Official".to_string(),
            artist: "Artist".to_string(),
            artist_mid: 42,
            cover_url: "https://i0.hdslb.com/a.jpg".to_string(),
            duration_secs: 180,
            part_title: Some("P1".to_string()),
            file_name: "Song.flac".to_string(),
            file_path: "C:/music/Song.flac".to_string(),
            quality_label: "Hi-Res".to_string(),
            size_bytes: 12_345,
            downloaded_at: 1_700_000_000,
        };

        // Serde roundtrip preserves every field.
        let json = serde_json::to_string(&record).unwrap();
        let back: DownloadRecord = serde_json::from_str(&json).unwrap();
        assert_eq!(record, back);

        // to_track mirrors the source metadata.
        let track = record.to_track();
        assert_eq!(track.bvid, record.bvid);
        assert_eq!(track.cid, record.cid);
        assert_eq!(track.part_title.as_deref(), Some("P1"));
        assert!(record.matches_track(&track));

        // Matching is case-insensitive on BV id and tolerates unresolved (`cid == 0`) tracks.
        let mut lower = track.clone();
        lower.bvid = record.bvid.to_ascii_lowercase();
        assert!(record.matches_track(&lower));
        let mut unresolved = track.clone();
        unresolved.cid = 0;
        assert!(record.matches_track(&unresolved));
        let mut other_part = track.clone();
        other_part.cid = 111;
        assert!(!record.matches_track(&other_part));

        // Legacy JSON missing the newer optional fields deserializes with defaults.
        let legacy = r#"{"key":"k","bvid":"bv","aid":1,"cid":2,"page":1,
            "title":"t","raw_title":"t","artist":"a","artist_mid":0,
            "cover_url":"","duration_secs":10,"file_name":"f","file_path":"p"}"#;
        let parsed: DownloadRecord = serde_json::from_str(legacy).unwrap();
        assert_eq!(parsed.part_title, None);
        assert_eq!(parsed.quality_label, "");
        assert_eq!(parsed.size_bytes, 0);
        assert_eq!(parsed.downloaded_at, 0);
    }

    #[test]
    fn test_settings_serde_defaults_and_url_normalization() {
        let parsed: AppSettings = serde_json::from_str("{}").expect("settings defaults");
        assert!((parsed.volume - 0.8).abs() < 1e-6);
        assert_eq!(parsed.repeat_mode, RepeatMode::ListLoop);
        assert!(parsed.dark_mode);
        assert!(parsed.clean_titles);
        assert!(parsed.lyrics_enabled);
        assert!((parsed.text_scale - 1.0).abs() < 1e-6);

        let partial: AppSettings =
            serde_json::from_str(r#"{"volume":0.3}"#).expect("partial settings");
        assert!((partial.volume - 0.3).abs() < 1e-6);
        assert!(partial.dark_mode);
        assert!(partial.clean_titles);

        assert_eq!(
            normalize_url("HTTP://i0.hdslb.com/a.jpg"),
            "https://i0.hdslb.com/a.jpg"
        );
        assert_eq!(
            normalize_url("  HtTp://i0.hdslb.com/a.jpg  "),
            "https://i0.hdslb.com/a.jpg"
        );
        assert_eq!(
            normalize_url("//i0.hdslb.com/a.jpg"),
            "https://i0.hdslb.com/a.jpg"
        );
        assert_eq!(
            normalize_url("https://i0.hdslb.com/a.jpg"),
            "https://i0.hdslb.com/a.jpg"
        );
    }
}
