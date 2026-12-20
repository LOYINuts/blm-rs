//! Smart online LRC lyrics resolution.
//!
//! - Extracts song title and artist from Bilibili video title and/or description.
//! - Concurrently searches LRCLIB and NetEase Cloud Music for synced `.lrc` candidates.
//! - Supports bilingual translation merging, manual candidate matching, and ±0.5s step
//!   (up to ±30s) calibration.

use anyhow::{Result, bail};
use cpui::i18n::Message;
use cpui::t;
use reqwest::header::{REFERER, USER_AGENT};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use crate::bili::DEFAULT_UA;
use crate::models::{Track, clean_music_title, push_collapsed_whitespace};

static NOISE_PAREN_RE: OnceLock<regex::Regex> = OnceLock::new();
static TAG_RE: OnceLock<regex::Regex> = OnceLock::new();
static OFFSET_RE: OnceLock<regex::Regex> = OnceLock::new();

const GENERIC_UPLOADER_KEYWORDS: &[&str] = &[
    "音乐",
    "录音棚",
    "搬运",
    "精选",
    "电台",
    "频道",
    "合集",
    "字幕",
    "纯享",
    "分享",
    "推荐",
    "歌单",
    "听歌",
    "音符",
    "music",
    "fm",
    "radio",
    "records",
    "channel",
    "mv",
    "bgm",
    "playlist",
];

#[derive(Debug, Clone, PartialEq)]
pub struct LyricLine {
    pub time_secs: f64,
    pub text: String,
    pub translation: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LyricSource {
    LrcLib,
    NetEase,
}

impl LyricSource {
    #[must_use]
    pub fn label(self) -> Message<'static> {
        match self {
            Self::LrcLib => t!("lyric-source-lrclib"),
            Self::NetEase => t!("lyric-source-netease"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct LyricCandidate {
    pub source: LyricSource,
    pub id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_secs: u64,
    pub has_synced: bool,
    pub synced_lrc: Option<String>,
    pub plain_lyrics: Option<String>,
}

#[derive(Debug, Clone)]
pub struct LyricsDoc {
    pub source: LyricSource,
    pub matched_title: String,
    pub matched_artist: String,
    pub synced: bool,
    pub lines: Vec<LyricLine>,
}

#[derive(Debug, Clone, Default)]
pub enum LyricStatus {
    #[default]
    Idle,
    Loading,
    Loaded(Arc<LyricsDoc>),
    NotFound,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedSongQuery {
    pub title: String,
    pub artist: String,
    pub query: String,
    pub confident: bool,
}

/// Extracts probable song title & artist from a Bilibili track's title, uploader, and optional
/// video description.
#[must_use]
pub fn extract_song_query(track: &Track, video_desc: Option<&str>) -> ExtractedSongQuery {
    let mut desc_title = String::new();
    let mut desc_artist = String::new();

    if let Some(desc) = video_desc {
        for raw_line in desc.lines().take(40) {
            let line = raw_line.trim();
            if line.is_empty() {
                continue;
            }
            if desc_title.is_empty()
                && let Some(val) = match_labeled_value(
                    line,
                    &[
                        "歌名",
                        "曲名",
                        "歌曲名",
                        "歌曲",
                        "原曲",
                        "bgm",
                        "song",
                        "title",
                    ],
                )
            {
                desc_title = strip_song_noise(&val);
            }
            if desc_artist.is_empty()
                && let Some(val) = match_labeled_value(
                    line,
                    &[
                        "歌手/乐队",
                        "歌手名",
                        "原唱",
                        "歌手",
                        "演唱",
                        "artist",
                        "singer",
                        "vocal",
                    ],
                )
            {
                desc_artist = strip_song_noise(&val);
            }
        }
    }

    // Prefer part title for multi-P videos when present
    let base_raw = track
        .part_title
        .as_deref()
        .filter(|p| !p.trim().is_empty())
        .unwrap_or(&track.raw_title);
    let cleaned_full = strip_song_noise(&clean_music_title(base_raw));

    // 1. Check guillemets/book brackets `《...》` / `「...」` / `『...』` (with optional `- Artist`)
    let bracket_match = extract_bracketed_song_and_artist(base_raw);

    // 2. Check dash / slash splits (`Artist - Song` or `Song - Artist`)
    let split_pair = split_title_artist(&cleaned_full);

    let uploader_clean = track.artist.trim().to_string();
    let uploader_primary = uploader_clean
        .split([',', '、', '/', '&'])
        .next()
        .unwrap_or("")
        .trim()
        .to_string();
    let uploader_is_generic = looks_like_generic_uploader(&uploader_clean);

    let (title, artist, confident) = if !desc_title.is_empty() {
        let art = if !desc_artist.is_empty() {
            desc_artist
        } else if !uploader_is_generic {
            uploader_primary
        } else {
            String::new()
        };
        (desc_title, art, true)
    } else if let Some((bt, bracket_artist)) = bracket_match {
        let mut art = if !desc_artist.is_empty() {
            desc_artist
        } else {
            bracket_artist
        };
        if art.is_empty()
            && let Some((a, b)) = &split_pair
        {
            if a.contains(&bt) {
                art = b.clone();
            } else if b.contains(&bt) {
                art = a.clone();
            }
        }
        if art.is_empty() && !uploader_is_generic {
            art = uploader_primary;
        }
        (bt, art, true)
    } else if let Some((left, right)) = split_pair {
        let left_is_uploader = !uploader_primary.is_empty()
            && left
                .to_lowercase()
                .contains(&uploader_primary.to_lowercase());
        let right_is_uploader = !uploader_primary.is_empty()
            && right
                .to_lowercase()
                .contains(&uploader_primary.to_lowercase());
        let (song, mut artist) = if left_is_uploader && !right_is_uploader {
            (right, left)
        } else if right_is_uploader && !left_is_uploader {
            (left, right)
        } else {
            // Heuristic: on Bilibili `歌手 - 歌名` is common when left is short; otherwise keep both
            (right, left)
        };
        if artist.is_empty() && !desc_artist.is_empty() {
            artist = desc_artist;
        }
        (song, artist, true)
    } else {
        let art = if !desc_artist.is_empty() {
            desc_artist
        } else if !uploader_is_generic {
            uploader_primary
        } else {
            String::new()
        };
        let has_art = !art.is_empty();
        let is_short_clean = cleaned_full.chars().count() <= 24 && !cleaned_full.is_empty();
        (cleaned_full, art, is_short_clean && has_art)
    };

    let title = trim_edge_punct(&title);
    let artist = trim_edge_punct(&artist);
    let query = if !title.is_empty() && !artist.is_empty() {
        format!("{title} {artist}")
    } else if !title.is_empty() {
        title.clone()
    } else {
        track.title.clone()
    };

    ExtractedSongQuery {
        title,
        artist,
        query,
        confident,
    }
}

fn match_labeled_value(line: &str, labels: &[&str]) -> Option<String> {
    for &label in labels {
        if line.is_char_boundary(label.len()) && line[..label.len()].eq_ignore_ascii_case(label) {
            let rest = &line[label.len()..];
            let trimmed = rest.trim_start();
            let Some(after_sep) = trimmed
                .strip_prefix('：')
                .or_else(|| trimmed.strip_prefix(':'))
                .or_else(|| trimmed.strip_prefix('='))
                .or_else(|| trimmed.strip_prefix('-'))
            else {
                continue;
            };
            let val = after_sep
                .trim()
                .trim_matches(['《', '》', '「', '」', '『', '』', '"', '\''])
                .trim();
            if !val.is_empty() && val.chars().count() <= 48 {
                return Some(val.to_string());
            }
        }
    }
    None
}

fn extract_bracketed_song_and_artist(raw: &str) -> Option<(String, String)> {
    static BRACKET_RE: OnceLock<regex::Regex> = OnceLock::new();
    let re = BRACKET_RE.get_or_init(|| {
        regex::Regex::new(
            r"[《「『]([^》」』]{1,40})[》」』](?:\s*[-—–/·]\s*([^【\[\(（|｜\r\n]{1,28}))?",
        )
        .expect("valid bracketed song regex")
    });
    for cap in re.captures_iter(raw) {
        let candidate = strip_song_noise(cap[1].trim());
        if !candidate.is_empty()
            && !matches!(
                candidate.to_lowercase().as_str(),
                "mv" | "live" | "cover" | "ost" | "bgm" | "纯享" | "翻唱" | "现场"
            )
        {
            let artist = cap
                .get(2)
                .map(|m| trim_edge_punct(&strip_song_noise(m.as_str())))
                .unwrap_or_default();
            return Some((candidate, artist));
        }
    }
    None
}

fn split_title_artist(cleaned: &str) -> Option<(String, String)> {
    for sep in [" - ", " — ", " – ", "｜", " | ", " / "] {
        if let Some((a, b)) = cleaned.split_once(sep) {
            let left = trim_edge_punct(a);
            let right = trim_edge_punct(b);
            if !left.is_empty()
                && !right.is_empty()
                && left.chars().count() <= 32
                && right.chars().count() <= 36
            {
                return Some((left, right));
            }
        }
    }
    None
}

fn strip_song_noise(s: &str) -> String {
    let re = NOISE_PAREN_RE.get_or_init(|| {
        regex::Regex::new(concat!(
            r"(?i)([\(（][^\)）]*(live|mv|official|video|ver\.?|version|cover|ost|hi-res|",
            r"flac|完整版|纯享|现场|翻唱|伴奏|无损|高音质|字幕|双语|音乐)[^\)）]*[\)）]|",
            r"【[^】]*】|\[[^\]]*\])"
        ))
        .expect("valid lyric noise regex")
    });
    let stripped = re.replace_all(s, " ");
    let mut out = String::with_capacity(stripped.len());
    push_collapsed_whitespace(&mut out, &stripped);
    out
}

fn trim_edge_punct(s: &str) -> String {
    s.trim()
        .trim_matches([
            '-', '—', '–', '|', '｜', '/', '·', ':', '：', '"', '\'', '《', '》', '「', '」', '『',
            '』',
        ])
        .trim()
        .to_string()
}

fn looks_like_generic_uploader(name: &str) -> bool {
    let lower = name.to_lowercase();
    GENERIC_UPLOADER_KEYWORDS
        .iter()
        .any(|kw| lower.contains(kw))
}

/// Parses standard LRC format (`[mm:ss.xx]`, `[mm:ss.xxx]`, `[mm:ss]`, multi-tag lines,
/// `[offset:]`).
#[must_use]
pub fn parse_lrc(lrc: &str) -> Vec<LyricLine> {
    let tag_re = TAG_RE.get_or_init(|| {
        regex::Regex::new(r"\[(\d{1,3}):(\d{2})(?:[.:](\d{1,3}))?\]")
            .expect("valid LRC timestamp regex")
    });
    let offset_re = OFFSET_RE.get_or_init(|| {
        regex::Regex::new(r"(?i)\[offset:\s*([+-]?\d+)\s*\]").expect("valid LRC offset regex")
    });

    let lrc = lrc.trim_start_matches('\u{feff}');
    let mut file_offset_secs = 0.0f64;
    if let Some(cap) = offset_re.captures(lrc)
        && let Ok(ms) = cap[1].parse::<i64>()
    {
        // Standard LRC offset: positive shifts lyrics earlier (subtract from timestamp)
        file_offset_secs = -(ms as f64) / 1000.0;
    }

    let mut out = Vec::new();
    for raw_line in lrc.lines() {
        let mut timestamps = Vec::new();
        // Strip timestamp tags in the same regex pass that parses them.
        let mut text_buf = String::new();
        let mut text_cursor = 0usize;
        for cap in tag_re.captures_iter(raw_line) {
            let Some(tag) = cap.get(0) else {
                continue;
            };
            text_buf.push_str(&raw_line[text_cursor..tag.start()]);
            text_cursor = tag.end();
            let mins: f64 = cap[1].parse().unwrap_or(0.0);
            let secs: f64 = cap[2].parse().unwrap_or(0.0);
            let frac: f64 = match cap.get(3).map(|m| m.as_str()) {
                Some(s) if s.len() == 1 => s.parse::<f64>().unwrap_or(0.0) / 10.0,
                Some(s) if s.len() == 2 => s.parse::<f64>().unwrap_or(0.0) / 100.0,
                Some(s) => s.parse::<f64>().unwrap_or(0.0) / 1000.0,
                None => 0.0,
            };
            let t = (mins * 60.0 + secs + frac + file_offset_secs).max(0.0);
            timestamps.push(t);
        }
        if timestamps.is_empty() {
            continue;
        }
        text_buf.push_str(&raw_line[text_cursor..]);
        let text = text_buf.trim();
        if text.is_empty() {
            continue;
        }
        let text = text.to_string();
        for t in timestamps {
            out.push(LyricLine {
                time_secs: t,
                text: text.clone(),
                translation: None,
            });
        }
    }

    out.sort_by(|a, b| a.time_secs.total_cmp(&b.time_secs));
    out
}

/// Merges translated LRC lines into `base` by matching closest timestamps within 0.45s.
///
/// Runs in `O(M log N)` time.
pub fn merge_lrc_translation(base: &mut [LyricLine], tlyric: &str) {
    let trans = parse_lrc(tlyric);
    if trans.is_empty() || base.is_empty() {
        return;
    }
    for tl in trans {
        let min_t = tl.time_secs - 0.45;
        let max_t = tl.time_secs + 0.45;
        let start = base.partition_point(|b| b.time_secs < min_t);
        // If the base track is already bilingual, a translation line identical to one of the
        // nearby originals must not be attached again to the other line (visible duplication).
        let already_present = base[start..]
            .iter()
            .take_while(|b| b.time_secs <= max_t)
            .any(|b| b.text == tl.text);
        if already_present {
            continue;
        }
        if let Some(best) = base[start..]
            .iter_mut()
            .take_while(|b| b.time_secs <= max_t)
            .filter(|b| b.translation.is_none() && b.text != tl.text)
            .min_by(|a, b| {
                (a.time_secs - tl.time_secs)
                    .abs()
                    .total_cmp(&(b.time_secs - tl.time_secs).abs())
            })
        {
            best.translation = Some(tl.text);
        }
    }
}

#[must_use]
pub fn plain_text_to_lines(text: &str) -> Vec<LyricLine> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|l| LyricLine {
            time_secs: 0.0,
            text: l.to_string(),
            translation: None,
        })
        .collect()
}

/// Returns the active lyric index for playback time `position_secs` calibrated by `offset_secs`
/// (positive values delay lyrics) using O(log N) binary search over the time-sorted lines.
#[must_use]
pub fn active_lyric_index(
    lines: &[LyricLine],
    position_secs: f64,
    offset_secs: f64,
) -> Option<usize> {
    if lines.is_empty() {
        return None;
    }
    let eff = (position_secs - offset_secs).max(0.0);
    let past = lines.partition_point(|line| line.time_secs <= eff + 0.05);
    past.checked_sub(1)
}

/// Concurrently searches LRCLIB and NetEase Cloud Music, scoring & ranking best matches first.
/// Returns the ranked candidates plus a provider error message when no provider yielded results.
pub async fn search_lyrics_candidates_with_error(
    http: &reqwest::Client,
    query: &str,
    hint_title: &str,
    hint_artist: &str,
    duration_secs: u64,
) -> (Vec<LyricCandidate>, Option<String>) {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return (Vec::new(), None);
    }

    let (lrclib_res, netease_res) =
        tokio::join!(search_lrclib(http, trimmed), search_netease(http, trimmed));

    let mut all = Vec::new();
    let mut errors = Vec::new();
    match lrclib_res {
        Ok(items) => all.extend(items),
        Err(err) => errors.push(err.to_string()),
    }
    match netease_res {
        Ok(items) => all.extend(items),
        Err(err) => errors.push(err.to_string()),
    }

    let ht = hint_title.to_lowercase();
    let ha = hint_artist.to_lowercase();
    all.sort_by_cached_key(|c| -score_candidate(c, &ht, &ha, duration_secs));

    // Deduplicate same source + id
    let mut dedup = Vec::with_capacity(all.len().min(14));
    for c in all {
        if !dedup
            .iter()
            .any(|x: &LyricCandidate| x.source == c.source && x.id == c.id)
        {
            dedup.push(c);
            if dedup.len() >= 14 {
                break;
            }
        }
    }
    let error = if dedup.is_empty() && !errors.is_empty() {
        Some(errors.join(" · "))
    } else {
        None
    };
    (dedup, error)
}

fn score_candidate(c: &LyricCandidate, ht: &str, ha: &str, duration_secs: u64) -> i32 {
    let mut score = 0i32;
    if c.has_synced {
        score += 35;
    } else if matches!(c.source, LyricSource::NetEase) && c.synced_lrc.is_none() {
        // NetEase search omits lyric presence until resolve; give slight benefit over plain-only.
        score += 20;
    }
    let ct = c.title.to_lowercase();
    let ca = c.artist.to_lowercase();

    if !ht.is_empty() && !ct.is_empty() {
        if ct == ht {
            score += 60;
        } else if ct.contains(ht) || ht.contains(&ct) {
            score += 32;
        }
    }
    if !ha.is_empty() && !ca.is_empty() {
        if ca == ha {
            score += 40;
        } else if ca.contains(ha) || ha.contains(&ca) {
            score += 22;
        }
    }
    if duration_secs > 0 && c.duration_secs > 0 {
        let diff = duration_secs.abs_diff(c.duration_secs);
        if diff <= 3 {
            score += 35;
        } else if diff <= 10 {
            score += 18;
        } else if diff <= 25 {
            score += 5;
        } else if diff > 60 {
            score -= 20;
        }
    }
    score
}

const MAX_LYRIC_JSON_BYTES: u64 = 4 * 1024 * 1024;

async fn read_body_capped(mut resp: reqwest::Response, max_bytes: u64) -> Result<Vec<u8>> {
    let declared = resp.content_length().unwrap_or(0);
    if declared > max_bytes {
        bail!("{}", t!("err-lyric-response-too-large"));
    }
    let mut body = Vec::with_capacity(declared.min(max_bytes).min(64 * 1024) as usize);
    while let Some(chunk) = resp.chunk().await? {
        if body.len() as u64 + chunk.len() as u64 > max_bytes {
            bail!("{}", t!("err-lyric-response-too-large"));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

async fn search_lrclib(http: &reqwest::Client, query: &str) -> Result<Vec<LyricCandidate>> {
    let resp = http
        .get("https://lrclib.net/api/search")
        .query(&[("q", query)])
        .header(
            USER_AGENT,
            concat!(
                "blm-rs/",
                env!("CARGO_PKG_VERSION"),
                " (+https://github.com/LOYINuts/blm-rs)"
            ),
        )
        .timeout(Duration::from_secs(8))
        .send()
        .await
        .map_err(|err| {
            let detail = err.to_string();
            anyhow::anyhow!("{}", t!("err-lyric-lrclib-request", err = detail.as_str()))
        })?;
    if !resp.status().is_success() {
        let status = resp.status().to_string();
        bail!("{}", t!("err-lyric-lrclib-http", status = status.as_str()));
    }
    let invalid = |err: &dyn std::fmt::Display| {
        let detail = err.to_string();
        anyhow::anyhow!("{}", t!("err-lyric-lrclib-invalid", err = detail.as_str()))
    };
    let body = read_body_capped(resp, MAX_LYRIC_JSON_BYTES).await?;
    let arr: Vec<serde_json::Value> = serde_json::from_slice(&body).map_err(|err| invalid(&err))?;
    let mut out = Vec::new();
    for item in arr.into_iter().take(10) {
        let id = item
            .get("id")
            .and_then(|v| v.as_u64())
            .map(|n| n.to_string())
            .unwrap_or_default();
        let title = item
            .get("trackName")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .trim()
            .to_string();
        if id.is_empty() || title.is_empty() {
            continue;
        }
        let artist = item
            .get("artistName")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .trim()
            .to_string();
        let album = item
            .get("albumName")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .trim()
            .to_string();
        let duration_secs = item
            .get("duration")
            .and_then(|v| v.as_f64())
            .map(|d| d.round().max(0.0) as u64)
            .unwrap_or(0);
        let synced_lrc = item
            .get("syncedLyrics")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let plain_lyrics = item
            .get("plainLyrics")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        if synced_lrc.is_none() && plain_lyrics.is_none() {
            continue;
        }
        out.push(LyricCandidate {
            source: LyricSource::LrcLib,
            id,
            title,
            artist,
            album,
            duration_secs,
            has_synced: synced_lrc.is_some(),
            synced_lrc,
            plain_lyrics,
        });
    }
    Ok(out)
}

async fn netease_get_json(
    http: &reqwest::Client,
    url: &str,
    query: &[(&str, &str)],
) -> Result<serde_json::Value> {
    let resp = http
        .get(url)
        .query(query)
        .header(USER_AGENT, DEFAULT_UA)
        .header(REFERER, "https://music.163.com/")
        .timeout(Duration::from_secs(8))
        .send()
        .await
        .map_err(|err| {
            let detail = err.to_string();
            anyhow::anyhow!("{}", t!("err-lyric-netease-request", err = detail.as_str()))
        })?;
    if !resp.status().is_success() {
        let status = resp.status().to_string();
        bail!("{}", t!("err-lyric-netease-http", status = status.as_str()));
    }
    let invalid = |err: &dyn std::fmt::Display| {
        let detail = err.to_string();
        anyhow::anyhow!("{}", t!("err-lyric-netease-invalid", err = detail.as_str()))
    };
    let body = read_body_capped(resp, MAX_LYRIC_JSON_BYTES).await?;
    let json: serde_json::Value = serde_json::from_slice(&body).map_err(|err| invalid(&err))?;
    if let Some(code) = json.get("code").and_then(|v| v.as_i64())
        && code != 200
    {
        bail!("{}", t!("err-lyric-netease-code", code = code));
    }
    Ok(json)
}

async fn search_netease(http: &reqwest::Client, query: &str) -> Result<Vec<LyricCandidate>> {
    let json = netease_get_json(
        http,
        "https://music.163.com/api/search/get/web",
        &[("s", query), ("type", "1"), ("limit", "8")],
    )
    .await?;
    let songs = json
        .pointer("/result/songs")
        .and_then(|v| v.as_array())
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let mut out = Vec::new();
    for s in songs {
        let id = s
            .get("id")
            .and_then(|v| v.as_u64())
            .map(|n| n.to_string())
            .unwrap_or_default();
        let title = s
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .trim()
            .to_string();
        if id.is_empty() || title.is_empty() {
            continue;
        }
        let artist = s
            .get("artists")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|a| a.get("name").and_then(|n| n.as_str()))
                    .collect::<Vec<_>>()
                    .join(" / ")
            })
            .unwrap_or_default();
        let album = s
            .pointer("/album/name")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .trim()
            .to_string();
        let duration_secs = s
            .get("duration")
            .and_then(|v| v.as_u64())
            .map(|ms| ms / 1000)
            .unwrap_or(0);
        out.push(LyricCandidate {
            source: LyricSource::NetEase,
            id,
            title,
            artist,
            album,
            duration_secs,
            has_synced: false,
            synced_lrc: None,
            plain_lyrics: None,
        });
    }
    Ok(out)
}

fn build_lyrics_doc(
    source: LyricSource,
    title: &str,
    artist: &str,
    synced_lrc: Option<&str>,
    tlyric: Option<&str>,
    plain_text: Option<&str>,
    empty_err: impl std::fmt::Display,
) -> Result<LyricsDoc> {
    if let Some(raw_lrc) = synced_lrc {
        let mut lines = parse_lrc(raw_lrc);
        if !lines.is_empty() {
            if let Some(tr) = tlyric.filter(|s| !s.trim().is_empty()) {
                merge_lrc_translation(&mut lines, tr);
            }
            return Ok(LyricsDoc {
                source,
                matched_title: title.to_string(),
                matched_artist: artist.to_string(),
                synced: true,
                lines,
            });
        }
    }
    if let Some(raw_plain) = plain_text {
        let lines = plain_text_to_lines(raw_plain);
        if !lines.is_empty() {
            return Ok(LyricsDoc {
                source,
                matched_title: title.to_string(),
                matched_artist: artist.to_string(),
                synced: false,
                lines,
            });
        }
    }
    bail!("{empty_err}")
}

/// Loads and parses the full [`LyricsDoc`] for a selected [`LyricCandidate`].
pub async fn resolve_candidate_lyrics(
    http: &reqwest::Client,
    candidate: &LyricCandidate,
) -> Result<LyricsDoc> {
    match candidate.source {
        LyricSource::LrcLib => build_lyrics_doc(
            LyricSource::LrcLib,
            &candidate.title,
            &candidate.artist,
            candidate.synced_lrc.as_deref(),
            None,
            candidate.plain_lyrics.as_deref(),
            t!("err-lyric-empty-candidate"),
        ),
        LyricSource::NetEase => {
            let json = netease_get_json(
                http,
                "https://music.163.com/api/song/lyric",
                &[("id", candidate.id.as_str()), ("lv", "1"), ("tv", "1")],
            )
            .await?;
            if json
                .get("nolyric")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
                || json
                    .get("uncollected")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
            {
                bail!("{}", t!("err-lyric-netease-empty"));
            }
            let raw_lrc = json.pointer("/lrc/lyric").and_then(|v| v.as_str());
            let raw_tlyric = json.pointer("/tlyric/lyric").and_then(|v| v.as_str());
            // Strip `[tag:...]` metadata headers so metadata-only payloads do not masquerade
            // as plain lyrics.
            let plain_fallback = raw_lrc.map(|raw| {
                raw.lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty() && !(l.starts_with('[') && l.ends_with(']')))
                    .collect::<Vec<_>>()
                    .join("\n")
            });
            build_lyrics_doc(
                LyricSource::NetEase,
                &candidate.title,
                &candidate.artist,
                raw_lrc,
                raw_tlyric,
                plain_fallback.as_deref(),
                t!("err-lyric-netease-empty"),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_track(raw_title: &str, artist: &str) -> Track {
        Track {
            bvid: "BV1test000001".to_string(),
            aid: 1,
            cid: 2,
            page: 1,
            title: clean_music_title(raw_title),
            raw_title: raw_title.to_string(),
            artist: artist.to_string(),
            artist_mid: 0,
            cover_url: String::new(),
            duration_secs: 240,
            part_title: None,
        }
    }

    #[test]
    fn test_extract_song_query_from_title_and_desc() {
        let t1 = mk_track(
            "在百万豪装录音棚大声听 进击的巨人ost 《Call your name》-澤野弘之【Hi-res】",
            "JLRS-LeoFM",
        );
        let q1 = extract_song_query(&t1, None);
        assert_eq!(q1.title, "Call your name");
        assert_eq!(q1.artist, "澤野弘之");
        assert!(q1.confident);

        let t2 = mk_track("深夜听完破防了！这首歌太好听了", "爱听音乐的小灵");
        let desc = "bgm: 晴天\nVocal：周杰伦\n喜欢的点个三连";
        let q2 = extract_song_query(&t2, Some(desc));
        assert_eq!(q2.title, "晴天");
        assert_eq!(q2.artist, "周杰伦");
        assert!(q2.confident);

        let t3 = mk_track(
            "【4K无损MV】周杰伦 - 稻香 (Official Video)",
            "周杰伦官方频道",
        );
        let q3 = extract_song_query(&t3, None);
        assert_eq!(q3.title, "稻香");
        assert_eq!(q3.artist, "周杰伦");

        // Multi-word label `歌手/乐队` must not be short-circuited by shorter prefix `歌手`
        let t4 = mk_track("现场版听哭了", "音乐搬运");
        let desc4 = "歌名：海阔天空\n歌手/乐队：Beyond";
        let q4 = extract_song_query(&t4, Some(desc4));
        assert_eq!(q4.title, "海阔天空");
        assert_eq!(q4.artist, "Beyond");

        // Empty candidate artist must not score as a substring match
        let empty_artist_cand = LyricCandidate {
            source: LyricSource::LrcLib,
            id: "1".to_string(),
            title: "晴天".to_string(),
            artist: String::new(),
            album: String::new(),
            duration_secs: 200,
            has_synced: true,
            synced_lrc: Some("[00:01.00]a".to_string()),
            plain_lyrics: None,
        };
        let real_artist_cand = LyricCandidate {
            artist: "周杰伦".to_string(),
            ..empty_artist_cand.clone()
        };
        assert!(
            score_candidate(&real_artist_cand, "晴天", "周杰伦", 200)
                > score_candidate(&empty_artist_cand, "晴天", "周杰伦", 200)
        );
    }

    #[test]
    fn test_parse_lrc_multi_timestamp_offset_and_translation() {
        let lrc = "[ti:Test]\n[offset:500]\n[00:02.00]Hello\n[00:05.50][00:10.00]Chorus\n";
        let mut lines = parse_lrc(lrc);
        assert_eq!(lines.len(), 3);
        assert!((lines[0].time_secs - 1.5).abs() < 0.01);
        assert_eq!(lines[0].text, "Hello");
        assert!((lines[1].time_secs - 5.0).abs() < 0.01);
        assert_eq!(lines[1].text, "Chorus");
        assert!((lines[2].time_secs - 9.5).abs() < 0.01);

        merge_lrc_translation(&mut lines, "[00:01.60]你好\n[00:05.00]副歌");
        assert_eq!(lines[0].translation.as_deref(), Some("你好"));
        assert_eq!(lines[1].translation.as_deref(), Some("副歌"));
        assert_eq!(lines[2].translation, None);

        // Two lines sharing close timestamps should receive distinct translations cleanly
        let mut dup = parse_lrc("[00:01.00]Line A\n[00:01.10]Line B\n");
        merge_lrc_translation(&mut dup, "[00:01.00]译文A\n[00:01.05]译文B");
        assert_eq!(dup[0].translation.as_deref(), Some("译文A"));
        assert_eq!(dup[1].translation.as_deref(), Some("译文B"));
    }

    #[test]
    fn test_merge_lrc_translation_skips_already_bilingual_duplicates() {
        let mut lines = parse_lrc("[00:01.00]Hello\n[00:01.00]你好\n");
        merge_lrc_translation(&mut lines, "[00:01.00]你好");
        // The existing "你好" must not be attached to "Hello" as a second copy.
        assert!(lines.iter().all(|l| l.translation.is_none()));
    }

    #[test]
    fn test_parse_lrc_malformed_and_embedded_tags() {
        // Malformed / metadata lines are skipped; embedded tags are stripped in a single pass.
        let lrc = concat!(
            "\u{feff}[ar:Artist]\n[bad]noise\n[00:01.00]Hello [world]\n",
            "[00:03.25][bad]Mid[00:04.00]dle\n[00:05.00]   \n[00:06.999]Frac\n"
        );
        let lines = parse_lrc(lrc);
        assert_eq!(lines.len(), 4);
        assert_eq!(lines[0].text, "Hello [world]");
        assert!((lines[0].time_secs - 1.0).abs() < 1e-6);
        assert_eq!(lines[1].text, "[bad]Middle");
        assert!((lines[1].time_secs - 3.25).abs() < 1e-6);
        assert_eq!(lines[2].text, "[bad]Middle");
        assert!((lines[2].time_secs - 4.0).abs() < 1e-6);
        assert_eq!(lines[3].text, "Frac");
        assert!((lines[3].time_secs - 6.999).abs() < 1e-6);

        // Empty and tag-only lines never panic or emit blank entries.
        assert!(parse_lrc("").is_empty());
        assert!(parse_lrc("[00:01.00]\n[offset:bad]\n").is_empty());
    }

    #[test]
    fn test_active_lyric_index_with_offset() {
        let lines = vec![
            LyricLine {
                time_secs: 1.0,
                text: "A".to_string(),
                translation: None,
            },
            LyricLine {
                time_secs: 5.0,
                text: "B".to_string(),
                translation: None,
            },
            LyricLine {
                time_secs: 10.0,
                text: "C".to_string(),
                translation: None,
            },
        ];
        assert_eq!(active_lyric_index(&lines, 4.7, 0.0), Some(0));
        // Positive offset delays lyrics: line B at 5s is not active until 5.5s.
        assert_eq!(active_lyric_index(&lines, 5.2, 0.5), Some(0));
        assert_eq!(active_lyric_index(&lines, 5.6, 0.5), Some(1));
        // Negative offset advances lyrics: line B at 5s becomes active at 4.5s.
        assert_eq!(active_lyric_index(&lines, 4.6, -0.5), Some(1));
    }
}
