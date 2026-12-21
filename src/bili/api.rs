//! Bilibili Web API client: search, charts, video details, audio streams, and favorites.

use anyhow::{Context, Result, bail};
use cpui::t;
use std::sync::OnceLock;

use crate::bili::BiliClient;
use crate::models::{
    AudioQuality, ChartPeriod, FavFolder, SearchItem, Track, VideoDetail, VideoPage,
    clean_music_title, normalize_url, parse_duration_str, strip_html_tags,
};

static FID_RE: OnceLock<regex::Regex> = OnceLock::new();
static ML_RE: OnceLock<regex::Regex> = OnceLock::new();
static SPACE_RE: OnceLock<regex::Regex> = OnceLock::new();
static UID_RE: OnceLock<regex::Regex> = OnceLock::new();
static BV_RE: OnceLock<regex::Regex> = OnceLock::new();
static SHORT_RE: OnceLock<regex::Regex> = OnceLock::new();
static AV_RE: OnceLock<regex::Regex> = OnceLock::new();

#[derive(Debug, Clone)]
pub struct AudioStreamInfo {
    pub urls: Vec<String>,
    pub bandwidth: u64,
    pub codec_id: u64,
    pub quality_label: String,
    pub mime_type: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FavImportInput {
    FolderId(u64),
    UserMid(u64),
}

pub fn parse_fav_import_input(raw: &str) -> Option<FavImportInput> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    // Match `fid=123456789` in URL query parameters.
    let fid_re =
        FID_RE.get_or_init(|| regex::Regex::new(r"(?i)[?&]fid=(\d+)").expect("valid fid regex"));
    if let Some(cap) = fid_re.captures(trimmed)
        && let Ok(id) = cap[1].parse::<u64>()
    {
        return Some(FavImportInput::FolderId(id));
    }

    // Match `ml123456789` favorite shortcuts (ASCII boundaries so CJK share text works).
    let ml_re = ML_RE.get_or_init(|| {
        regex::Regex::new(r"(?i)(?:^|[^0-9A-Za-z])ml(\d+)(?:$|[^0-9A-Za-z])")
            .expect("valid ml regex")
    });
    if let Some(cap) = ml_re.captures(trimmed)
        && let Ok(id) = cap[1].parse::<u64>()
    {
        return Some(FavImportInput::FolderId(id));
    }

    // Match `space.bilibili.com/<mid>` URLs.
    let space_re = SPACE_RE.get_or_init(|| {
        regex::Regex::new(concat!(
            r"(?i)(?:^|[/:.@])space\.bilibili\.com/(\d+)",
            r"(?:[/?#]|$)"
        ))
        .expect("valid space regex")
    });
    if let Some(cap) = space_re.captures(trimmed)
        && let Ok(mid) = cap[1].parse::<u64>()
    {
        return Some(FavImportInput::UserMid(mid));
    }

    // Explicit UID/MID input such as `uid:123` or `mid 456`.
    let uid_re = UID_RE.get_or_init(|| {
        regex::Regex::new(r"(?i)^(?:uid|mid)[:：\s]*(\d+)$").expect("valid uid regex")
    });
    if let Some(cap) = uid_re.captures(trimmed)
        && let Ok(mid) = cap[1].parse::<u64>()
    {
        return Some(FavImportInput::UserMid(mid));
    }

    // Bare digits are treated as a favorite folder ID (`media_id` / `fid`).
    if trimmed.chars().all(|c| c.is_ascii_digit())
        && let Ok(id) = trimmed.parse::<u64>()
    {
        return Some(FavImportInput::FolderId(id));
    }

    None
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VideoInput {
    Bvid(String),
    Aid(u64),
    ShortUrl(String),
}

pub fn parse_video_input(raw: &str) -> Option<VideoInput> {
    let trimmed = raw.trim();
    // Match `BV<10-char id>` identifiers with ASCII boundaries.
    let bv_re = BV_RE.get_or_init(|| {
        regex::Regex::new(r"(?i)(?:^|[^0-9A-Za-z])bv([0-9A-Za-z]{10})(?:$|[^0-9A-Za-z])")
            .expect("valid bv regex")
    });
    if let Some(cap) = bv_re.captures(trimmed) {
        return Some(VideoInput::Bvid(format!("BV{}", &cap[1])));
    }

    // Match `b23.tv` short links that require resolution.
    let short_re = SHORT_RE.get_or_init(|| {
        regex::Regex::new(r"(https?://b23\.tv/[0-9A-Za-z]+)").expect("valid short URL regex")
    });
    if let Some(cap) = short_re.captures(trimmed) {
        return Some(VideoInput::ShortUrl(cap[1].to_string()));
    }

    // Match legacy `av<number>` identifiers with ASCII boundaries.
    let av_re = AV_RE.get_or_init(|| {
        regex::Regex::new(r"(?i)(?:^|[^0-9A-Za-z])av(\d+)(?:$|[^0-9A-Za-z])")
            .expect("valid av regex")
    });
    if let Some(cap) = av_re.captures(trimmed)
        && let Ok(aid) = cap[1].parse::<u64>()
    {
        return Some(VideoInput::Aid(aid));
    }

    None
}

fn bili_response_err(err: reqwest::Error) -> anyhow::Error {
    let detail = err.to_string();
    anyhow::anyhow!("{}", t!("err-bili-response-failed", err = detail.as_str()))
}

async fn parse_bili_json_allow(
    resp: reqwest::Response,
    allowed_codes: &[i64],
    fmt_err: impl FnOnce(i64, &str) -> String,
) -> Result<serde_json::Value> {
    if !resp.status().is_success() {
        let status = resp.status().to_string();
        bail!("{}", t!("err-bili-http", status = status.as_str()));
    }
    let json: serde_json::Value = resp.json().await.map_err(bili_response_err)?;
    let code = json.get("code").and_then(|v| v.as_i64()).unwrap_or(-1);
    if !allowed_codes.contains(&code) {
        let msg = json
            .get("message")
            .and_then(|v| v.as_str())
            .map(str::to_string)
            .unwrap_or_else(|| t!("bili-unknown-error").to_string());
        bail!("{}", fmt_err(code, msg.as_str()));
    }
    Ok(json)
}

async fn parse_bili_json(
    resp: reqwest::Response,
    fmt_err: impl FnOnce(i64, &str) -> String,
) -> Result<serde_json::Value> {
    parse_bili_json_allow(resp, &[0], fmt_err).await
}

fn host_is_allowed_bili_url(url: &reqwest::Url) -> bool {
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || matches!(url.port(), Some(port) if port != 443)
    {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    host == "b23.tv" || host == "bilibili.com" || host.ends_with(".bilibili.com")
}

impl BiliClient {
    async fn fetch_wbi_json_raw(
        &self,
        url: &str,
        raw_params: Vec<(String, String)>,
    ) -> Result<serde_json::Value> {
        let mut attempt = 0u8;
        loop {
            let (params, keys) = self.sign_params_with_keys(raw_params.clone()).await?;
            let resp = self.fetch_with_cookies(url, &params).await?;
            if !resp.status().is_success() {
                let status = resp.status().to_string();
                bail!("{}", t!("err-bili-http", status = status.as_str()));
            }
            let json: serde_json::Value = resp.json().await.map_err(bili_response_err)?;
            let code = json.get("code").and_then(|v| v.as_i64()).unwrap_or(-1);
            if attempt == 0 && matches!(code, -403 | -352) {
                attempt = 1;
                self.invalidate_wbi_keys_if_unchanged_sync(&keys);
                continue;
            }
            return Ok(json);
        }
    }

    pub async fn resolve_short_url(&self, short_url: &str) -> Result<VideoInput> {
        let initial = if let Some(rest) = short_url.strip_prefix("http://") {
            format!("https://{rest}")
        } else {
            short_url.to_string()
        };
        let mut current = reqwest::Url::parse(&initial)
            .map_err(|_| anyhow::anyhow!("{}", t!("err-bili-short-url", url = short_url)))?;

        for _ in 0..5 {
            if !host_is_allowed_bili_url(&current) {
                bail!("{}", t!("err-bili-short-url", url = current.as_str()));
            }
            match parse_video_input(current.as_str()) {
                Some(VideoInput::Bvid(b)) => return Ok(VideoInput::Bvid(b)),
                Some(VideoInput::Aid(a)) => return Ok(VideoInput::Aid(a)),
                _ => {}
            }
            let resp = self
                .no_redirect_http()
                .get(current.clone())
                .header(reqwest::header::USER_AGENT, crate::bili::DEFAULT_UA)
                .send()
                .await
                .map_err(bili_response_err)?;
            if resp.status().is_redirection()
                && let Some(loc) = resp.headers().get(reqwest::header::LOCATION)
                && let Ok(loc_str) = loc.to_str()
                && let Ok(next) = current.join(loc_str)
            {
                current = next;
                continue;
            }
            current = resp.url().clone();
            break;
        }
        if !host_is_allowed_bili_url(&current) {
            bail!("{}", t!("err-bili-short-url", url = current.as_str()));
        }
        match parse_video_input(current.as_str()) {
            Some(VideoInput::ShortUrl(_)) | None => {
                bail!("{}", t!("err-bili-short-url", url = current.as_str()))
            }
            Some(resolved) => Ok(resolved),
        }
    }

    pub async fn search_videos(&self, keyword: &str, page: u32) -> Result<Vec<SearchItem>> {
        Ok(self.search_videos_page(keyword, page).await?.0)
    }

    pub async fn search_videos_page(
        &self,
        keyword: &str,
        page: u32,
    ) -> Result<(Vec<SearchItem>, bool)> {
        let json = self
            .fetch_wbi_json_raw(
                "https://api.bilibili.com/x/web-interface/wbi/search/type",
                vec![
                    ("search_type".to_string(), "video".to_string()),
                    ("keyword".to_string(), keyword.to_string()),
                    ("page".to_string(), page.max(1).to_string()),
                    ("page_size".to_string(), "24".to_string()),
                ],
            )
            .await?;
        let code = json.get("code").and_then(|v| v.as_i64()).unwrap_or(-1);
        if code != 0 {
            let msg = json
                .get("message")
                .and_then(|v| v.as_str())
                .map(str::to_string)
                .unwrap_or_else(|| t!("bili-unknown-error").to_string());
            bail!("{}", t!("err-bili-search", code = code, msg = msg.as_str()));
        }

        let results = json
            .pointer("/data/result")
            .and_then(|v| v.as_array())
            .map(Vec::as_slice)
            .unwrap_or(&[]);

        let has_more = json
            .pointer("/data/numPages")
            .and_then(|v| v.as_u64())
            .map(|num_pages| u64::from(page.max(1)) < num_pages)
            .or_else(|| {
                json.pointer("/data/numResults")
                    .and_then(|v| v.as_u64())
                    .map(|total| u64::from(page.max(1)) * 24 < total)
            })
            .unwrap_or(results.len() >= 24);
        let items = results
            .iter()
            .filter_map(parse_search_video_item)
            .collect::<Vec<_>>();
        Ok((items, has_more))
    }

    /// Fetches Bilibili's current trending search keywords for the search box.
    ///
    /// Tries the signed `search/square` endpoint first, then the legacy unsigned `hotword`
    /// endpoint; an empty vector means "no keywords available" so the UI keeps its fallback.
    pub async fn fetch_hot_search_words(&self, limit: usize) -> Result<Vec<String>> {
        let limit_count = limit.clamp(1, 20);
        let limit = limit_count.to_string();
        if let Ok(json) = self
            .fetch_wbi_json_raw(
                "https://api.bilibili.com/x/web-interface/search/square",
                vec![
                    ("limit".to_string(), limit.clone()),
                    ("platform".to_string(), "pc".to_string()),
                ],
            )
            .await
        {
            let mut words = parse_hot_search_words(&json);
            if !words.is_empty() {
                words.truncate(limit_count);
                return Ok(words);
            }
        }

        let resp = self
            .fetch_with_cookies(
                "https://s.search.bilibili.com/main/hotword",
                &[("limit".to_string(), limit)],
            )
            .await?;
        if !resp.status().is_success() {
            let status = resp.status().to_string();
            bail!("{}", t!("err-bili-http", status = status.as_str()));
        }
        let json: serde_json::Value = resp.json().await.map_err(bili_response_err)?;
        let mut words = parse_hot_search_words(&json);
        words.truncate(limit_count);
        Ok(words)
    }

    pub async fn fetch_music_ranking(&self) -> Result<Vec<SearchItem>> {
        // Music zone rid=3 (音乐区排行榜)
        let json = match self
            .fetch_wbi_json_raw(
                "https://api.bilibili.com/x/web-interface/ranking/v2",
                vec![
                    ("rid".to_string(), "3".to_string()),
                    ("type".to_string(), "all".to_string()),
                ],
            )
            .await
        {
            Ok(j) => j,
            Err(_) => return self.fetch_popular_music_fallback().await,
        };
        let code = json.get("code").and_then(|v| v.as_i64()).unwrap_or(-1);
        if code != 0 {
            // Fallback to general popular feed if ranking v2 fails
            return self.fetch_popular_music_fallback().await;
        }

        let list = json
            .pointer("/data/list")
            .and_then(|v| v.as_array())
            .map(Vec::as_slice)
            .unwrap_or(&[]);

        let items: Vec<SearchItem> = list
            .iter()
            .take(40)
            .filter_map(parse_ranking_item)
            .collect();
        if items.is_empty() {
            return self.fetch_popular_music_fallback().await;
        }
        Ok(items)
    }

    async fn fetch_popular_music_fallback(&self) -> Result<Vec<SearchItem>> {
        self.search_videos("音乐 MV", 1).await
    }

    /// Fetches available weekly periods for Bilibili Music Center charts
    /// (`https://music.bilibili.com/pc/rank?list_type=...`), sorted newest-first.
    /// `list_type = 1` -> B站热歌榜, `list_type = 2` -> B站原创音乐榜.
    pub async fn fetch_music_center_periods(&self, list_type: u8) -> Result<Vec<ChartPeriod>> {
        let period_resp = self
            .fetch_with_cookies_and_referer(
                "https://api.bilibili.com/x/copyright-music-publicity/toplist/all_period",
                &[("list_type".to_string(), list_type.to_string())],
                Some("https://music.bilibili.com/"),
            )
            .await?;
        let period_json = parse_bili_json(period_resp, |code, msg| {
            t!("err-bili-chart-fetch", code = code, msg = msg).to_string()
        })
        .await?;
        let periods = parse_all_music_center_periods(&period_json);
        if periods.is_empty() {
            bail!("{}", t!("err-bili-chart-periods-empty"));
        }
        Ok(periods)
    }

    /// Fetches tracks for a specific Bilibili Music Center chart period (`list_id`).
    pub async fn fetch_music_center_list(&self, list_id: u64) -> Result<Vec<SearchItem>> {
        let list_resp = self
            .fetch_with_cookies_and_referer(
                "https://api.bilibili.com/x/copyright-music-publicity/toplist/music_list",
                &[("list_id".to_string(), list_id.to_string())],
                Some("https://music.bilibili.com/"),
            )
            .await?;
        let list_json = parse_bili_json(list_resp, |code, msg| {
            t!("err-bili-chart-fetch", code = code, msg = msg).to_string()
        })
        .await?;

        let entries = list_json
            .pointer("/data/list")
            .and_then(|v| v.as_array())
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let items: Vec<SearchItem> = entries.iter().filter_map(parse_music_center_item).collect();
        if items.is_empty() {
            bail!("{}", t!("err-bili-chart-empty"));
        }
        Ok(items)
    }

    /// Fetches the latest chart + all weekly periods from Bilibili Music Center.
    pub async fn fetch_music_center_chart(
        &self,
        list_type: u8,
    ) -> Result<(Vec<ChartPeriod>, Vec<SearchItem>)> {
        let periods = self.fetch_music_center_periods(list_type).await?;
        let latest = periods[0];
        let items = self.fetch_music_center_list(latest.list_id).await?;
        Ok((periods, items))
    }

    /// Fetches the Bilibili Music Channel recommendation feed
    /// (`https://www.bilibili.com/c/music/`).
    ///
    /// The feed is personalized per account when signed in via cookies. Increment
    /// `display_id` to load fresh batches.
    pub async fn fetch_music_channel_feed(&self, display_id: u32) -> Result<Vec<SearchItem>> {
        let resp = self
            .fetch_with_cookies_and_referer(
                "https://api.bilibili.com/x/web-interface/region/feed/rcmd",
                &[
                    ("display_id".to_string(), display_id.max(1).to_string()),
                    ("request_cnt".to_string(), "20".to_string()),
                    ("from_region".to_string(), "1003".to_string()),
                ],
                Some("https://www.bilibili.com/c/music/"),
            )
            .await?;
        let json = parse_bili_json(resp, |code, msg| {
            t!("err-bili-channel-fetch", code = code, msg = msg).to_string()
        })
        .await?;
        let archives = json
            .pointer("/data/archives")
            .and_then(|v| v.as_array())
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let items: Vec<SearchItem> = archives
            .iter()
            .filter_map(parse_music_channel_item)
            .collect();
        if items.is_empty() {
            bail!("{}", t!("err-bili-channel-empty"));
        }
        Ok(items)
    }

    pub async fn fetch_video_detail(&self, input: &VideoInput) -> Result<VideoDetail> {
        let query = match input {
            VideoInput::Bvid(bv) => vec![("bvid".to_string(), bv.clone())],
            VideoInput::Aid(aid) => vec![("aid".to_string(), aid.to_string())],
            VideoInput::ShortUrl(url) => {
                let resolved = self.resolve_short_url(url).await?;
                return Box::pin(self.fetch_video_detail(&resolved)).await;
            }
        };

        let resp = self
            .fetch_with_cookies("https://api.bilibili.com/x/web-interface/view", &query)
            .await?;

        let json = parse_bili_json(resp, |code, msg| {
            t!("err-bili-video-detail", code = code, msg = msg).to_string()
        })
        .await?;

        let data = json
            .get("data")
            .filter(|v| v.is_object())
            .with_context(|| t!("err-bili-missing-data").to_string())?;
        let bvid = data
            .get("bvid")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        if bvid.is_empty() {
            bail!("{}", t!("err-bili-missing-data"));
        }
        let aid = data.get("aid").and_then(|v| v.as_u64()).unwrap_or(0);
        let title = strip_html_tags(
            data.get("title")
                .and_then(|v| v.as_str())
                .unwrap_or_default(),
        );
        let desc = data
            .get("desc")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let artist = data
            .pointer("/owner/name")
            .and_then(|v| v.as_str())
            .map(str::to_string)
            .unwrap_or_else(|| t!("common-unknown-artist").to_string());
        let artist_mid = data
            .pointer("/owner/mid")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let cover_url = data
            .get("pic")
            .and_then(|v| v.as_str())
            .map(normalize_url)
            .unwrap_or_default();
        let duration_secs = data.get("duration").and_then(|v| v.as_u64()).unwrap_or(0);

        let mut pages = Vec::new();
        if let Some(arr) = data.get("pages").and_then(|v| v.as_array()) {
            for p in arr {
                let cid = p.get("cid").and_then(|v| v.as_u64()).unwrap_or(0);
                let page = p.get("page").and_then(|v| v.as_u64()).unwrap_or(1) as u32;
                let part = p
                    .get("part")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string();
                let dur = p.get("duration").and_then(|v| v.as_u64()).unwrap_or(0);
                pages.push(VideoPage {
                    cid,
                    page,
                    part,
                    duration_secs: dur,
                });
            }
        }

        if pages.is_empty() || pages.iter().all(|page| page.cid == 0) {
            let cid = data.get("cid").and_then(|v| v.as_u64()).unwrap_or(0);
            if cid == 0 {
                bail!("{}", t!("err-bili-missing-data"));
            }
            pages.clear();
            pages.push(VideoPage {
                cid,
                page: 1,
                part: title.clone(),
                duration_secs,
            });
        }

        Ok(VideoDetail {
            bvid,
            aid,
            title,
            desc,
            artist,
            artist_mid,
            cover_url,
            duration_secs,
            pages,
        })
    }

    pub async fn fetch_audio_stream(
        &self,
        bvid: &str,
        cid: u64,
        quality: AudioQuality,
    ) -> Result<AudioStreamInfo> {
        let json = self
            .fetch_wbi_json_raw(
                "https://api.bilibili.com/x/player/wbi/playurl",
                vec![
                    ("bvid".to_string(), bvid.to_string()),
                    ("cid".to_string(), cid.to_string()),
                    ("qn".to_string(), "80".to_string()),
                    ("fnval".to_string(), "4048".to_string()),
                    ("fnver".to_string(), "0".to_string()),
                    ("fourk".to_string(), "1".to_string()),
                ],
            )
            .await?;
        let code = json.get("code").and_then(|v| v.as_i64()).unwrap_or(-1);
        if code != 0 {
            let msg = json
                .get("message")
                .and_then(|v| v.as_str())
                .map(str::to_string)
                .unwrap_or_else(|| t!("bili-unknown-error").to_string());
            bail!(
                "{}",
                t!("err-bili-playurl", code = code, msg = msg.as_str())
            );
        }

        let mut flac_candidate: Option<AudioStreamInfo> = None;
        if let Some(flac_audio) = json.pointer("/data/dash/flac/audio")
            && flac_audio.is_object()
        {
            let urls = extract_dash_urls(flac_audio);
            if !urls.is_empty() {
                let bandwidth = flac_audio
                    .get("bandwidth")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(1_000_000);
                let kbps = bandwidth / 1000;
                let quality_label = if kbps > 0 {
                    format!("Hi-Res FLAC {kbps} kbps")
                } else {
                    "Hi-Res FLAC".to_string()
                };
                let mime_type = flac_audio
                    .get("mimeType")
                    .or_else(|| flac_audio.get("mime_type"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("audio/flac")
                    .to_string();
                flac_candidate = Some(AudioStreamInfo {
                    urls,
                    bandwidth,
                    codec_id: 30251,
                    quality_label,
                    mime_type,
                });
            }
        }

        let mut candidates: Vec<AudioStreamInfo> = Vec::new();
        if let Some(audios) = json.pointer("/data/dash/audio").and_then(|v| v.as_array()) {
            for a in audios {
                let urls = extract_dash_urls(a);
                if !urls.is_empty() {
                    let bandwidth = a.get("bandwidth").and_then(|v| v.as_u64()).unwrap_or(0);
                    let codec_id = a.get("id").and_then(|v| v.as_u64()).unwrap_or(0);
                    let mime_type = a
                        .get("mimeType")
                        .or_else(|| a.get("mime_type"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("audio/mp4")
                        .to_string();
                    let tier = match codec_id {
                        30280 => "HQ AAC",
                        30232 => "AAC",
                        30216 => "AAC Low",
                        _ => "DASH AAC",
                    };
                    let kbps = bandwidth / 1000;
                    let quality_label = if kbps > 0 {
                        format!("{tier} {kbps} kbps")
                    } else {
                        tier.to_string()
                    };
                    candidates.push(AudioStreamInfo {
                        urls,
                        bandwidth,
                        codec_id,
                        quality_label,
                        mime_type,
                    });
                }
            }
        }

        if let Some(selected) = select_audio_stream(flac_candidate, candidates, quality) {
            return Ok(selected);
        }

        // Fallback: legacy durl mp4. The audio engine treats `urls` as mirrors, so refusing
        // multi-segment responses is safer than silently playing only the first segment.
        if let Some(durl) = json.pointer("/data/durl").and_then(|v| v.as_array()) {
            if durl.len() > 1 {
                bail!("{}", t!("err-bili-legacy-multi-segment"));
            }
            if let Some(durl_obj) = durl.first() {
                let mut durl_urls = Vec::new();
                if let Some(u) = durl_obj
                    .get("url")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    durl_urls.push(u.to_string());
                }
                if let Some(backups) = durl_obj.get("backup_url").and_then(|v| v.as_array()) {
                    for b in backups {
                        if let Some(u) = b.as_str().map(str::trim).filter(|s| !s.is_empty())
                            && !durl_urls.iter().any(|existing| existing == u)
                        {
                            durl_urls.push(u.to_string());
                        }
                    }
                }
                if !durl_urls.is_empty() {
                    return Ok(AudioStreamInfo {
                        urls: durl_urls,
                        bandwidth: 0,
                        codec_id: 0,
                        quality_label: "MP4".to_string(),
                        mime_type: "video/mp4".to_string(),
                    });
                }
            }
        }

        bail!("{}", t!("err-bili-no-audio-stream"))
    }

    pub async fn fetch_user_fav_folders(&self, mid: u64) -> Result<Vec<FavFolder>> {
        let resp = self
            .fetch_with_cookies(
                "https://api.bilibili.com/x/v3/fav/folder/created/list-all",
                &[("up_mid".to_string(), mid.to_string())],
            )
            .await?;

        let json = parse_bili_json(resp, |code, msg| {
            t!("err-bili-fav-folders", code = code, msg = msg).to_string()
        })
        .await?;

        let list = json
            .pointer("/data/list")
            .and_then(|v| v.as_array())
            .map(Vec::as_slice)
            .unwrap_or(&[]);

        Ok(list.iter().map(parse_fav_folder_entry).collect())
    }

    /// Creates a new Bilibili favorite folder.
    ///
    /// `privacy = 1` creates a private folder and `0` creates a public one. Requires
    /// `bili_jct`.
    pub async fn create_bili_fav_folder(
        &self,
        title: &str,
        privacy_private: bool,
    ) -> Result<FavFolder> {
        let csrf = self
            .csrf_token()
            .with_context(|| t!("err-bili-missing-csrf").to_string())?;
        let privacy = if privacy_private { "1" } else { "0" };
        let resp = self
            .post_form_with_cookies(
                "https://api.bilibili.com/x/v3/fav/folder/add",
                &[
                    ("title", title.trim()),
                    ("intro", ""),
                    ("privacy", privacy),
                    ("csrf", csrf.as_str()),
                ],
            )
            .await?;
        let json = parse_bili_json(resp, |code, msg| {
            t!("err-bili-fav-create", code = code, msg = msg).to_string()
        })
        .await?;
        let data = json
            .get("data")
            .with_context(|| t!("err-bili-missing-data").to_string())?;
        let folder = parse_fav_folder_entry(data);
        if folder.id == 0 {
            bail!("{}", t!("err-bili-fav-create-empty"));
        }
        Ok(folder)
    }

    /// Adds (`add = true`) or removes (`add = false`) a video (`aid`) in favorite folder
    /// `media_id`.
    pub async fn deal_bili_fav_resource(&self, aid: u64, media_id: u64, add: bool) -> Result<()> {
        let csrf = self
            .csrf_token()
            .with_context(|| t!("err-bili-missing-csrf").to_string())?;
        let rid_str = aid.to_string();
        let fid_str = media_id.to_string();
        let (add_ids, del_ids) = if add {
            (fid_str.as_str(), "")
        } else {
            ("", fid_str.as_str())
        };
        let resp = self
            .post_form_with_cookies(
                "https://api.bilibili.com/x/v3/fav/resource/deal",
                &[
                    ("rid", rid_str.as_str()),
                    ("type", "2"),
                    ("add_media_ids", add_ids),
                    ("del_media_ids", del_ids),
                    ("csrf", csrf.as_str()),
                ],
            )
            .await?;
        let allowed: &[i64] = if add { &[0, 11201] } else { &[0] };
        let _ = parse_bili_json_allow(resp, allowed, |code, msg| {
            t!("err-bili-fav-deal", code = code, msg = msg).to_string()
        })
        .await?;
        Ok(())
    }

    pub async fn resolve_track_aid(&self, bvid: &str, existing_aid: u64) -> Result<u64> {
        if existing_aid > 0 {
            return Ok(existing_aid);
        }
        let detail = self
            .fetch_video_detail(&VideoInput::Bvid(bvid.to_string()))
            .await?;
        if detail.aid == 0 {
            bail!("{}", t!("err-resolve-audio-part"));
        }
        Ok(detail.aid)
    }

    async fn fetch_fav_folder_page(
        &self,
        media_id: u64,
        page: u32,
        public_err: bool,
    ) -> Result<(Option<String>, Vec<Track>, bool)> {
        let resp = self
            .fetch_with_cookies(
                "https://api.bilibili.com/x/v3/fav/resource/list",
                &[
                    ("media_id".to_string(), media_id.to_string()),
                    ("pn".to_string(), page.max(1).to_string()),
                    ("ps".to_string(), "20".to_string()),
                    ("platform".to_string(), "web".to_string()),
                ],
            )
            .await?;

        let json = parse_bili_json(resp, |code, msg| {
            if public_err {
                t!("err-bili-public-fav", code = code, msg = msg).to_string()
            } else {
                t!("err-bili-fav-tracks", code = code, msg = msg).to_string()
            }
        })
        .await?;

        let folder_title = json
            .pointer("/data/info/title")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let has_more = json
            .pointer("/data/has_more")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let medias = json
            .pointer("/data/medias")
            .and_then(|v| v.as_array())
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let tracks = medias.iter().filter_map(parse_fav_media_item).collect();
        Ok((folder_title, tracks, has_more))
    }

    pub async fn fetch_fav_folder_tracks(
        &self,
        media_id: u64,
        page: u32,
    ) -> Result<(Vec<Track>, bool)> {
        let (_, tracks, has_more) = self.fetch_fav_folder_page(media_id, page, false).await?;
        Ok((tracks, has_more))
    }

    /// Fetches all tracks (up to 25 pages / 500 items) of a Bilibili favorite folder.
    /// Returns `(folder_title, tracks)`.
    pub async fn import_public_fav_folder(
        &self,
        media_id: u64,
        allow_empty: bool,
    ) -> Result<(String, Vec<Track>)> {
        let mut all_tracks = Vec::new();
        let mut seen_bvids = std::collections::HashSet::new();
        let id_str = media_id.to_string();
        let mut folder_title = t!("bili-fav-fallback-title", id = id_str.as_str()).to_string();

        for page in 1..=25u32 {
            let (title, tracks, has_more) = self
                .fetch_fav_folder_page(media_id, page, !allow_empty)
                .await?;
            if page == 1
                && let Some(t) = title
            {
                folder_title = t;
            }
            if tracks.is_empty() && !has_more {
                break;
            }
            for track in tracks {
                // BV IDs are case-sensitive base58 strings; preserve exact-case deduplication.
                if seen_bvids.insert(track.bvid.clone()) {
                    all_tracks.push(track);
                }
            }
            if !has_more {
                break;
            }
        }

        if all_tracks.is_empty() && !allow_empty {
            bail!("{}", t!("err-bili-public-fav-empty"));
        }

        Ok((folder_title, all_tracks))
    }
}

fn parse_all_music_center_periods(json: &serde_json::Value) -> Vec<ChartPeriod> {
    let Some(years) = json.pointer("/data/list").and_then(|v| v.as_object()) else {
        return Vec::new();
    };
    let mut periods = Vec::new();
    for (year_key, val) in years {
        let Some(arr) = val.as_array() else {
            continue;
        };
        let year = year_key.parse::<u16>().unwrap_or(0);
        for item in arr {
            let list_id = item.get("ID").and_then(|v| v.as_u64()).unwrap_or(0);
            if list_id == 0 {
                continue;
            }
            let period = item
                .get("priod")
                .or_else(|| item.get("period"))
                .and_then(|v| v.as_u64())
                .unwrap_or(0) as u32;
            let publish_time = item
                .get("publish_time")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            periods.push(ChartPeriod {
                list_id,
                period,
                publish_time,
                year,
            });
        }
    }
    periods.sort_by_key(|a| std::cmp::Reverse((a.publish_time, a.list_id)));
    periods
}

fn json_nonempty_str(v: Option<&serde_json::Value>) -> Option<&str> {
    v.and_then(|x| x.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

struct SearchItemSpec<'a> {
    bvid: String,
    aid: u64,
    cid: u64,
    raw_title_src: &'a str,
    artist_opt: Option<&'a str>,
    artist_mid: u64,
    cover_opt: Option<&'a str>,
    duration_secs: u64,
    play_count: u64,
}

fn make_search_item(spec: SearchItemSpec<'_>) -> SearchItem {
    let raw_title = strip_html_tags(spec.raw_title_src);
    let title = clean_music_title(&raw_title);
    let artist = spec
        .artist_opt
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| t!("common-unknown-artist").to_string());
    let cover_url = spec.cover_opt.map(normalize_url).unwrap_or_default();
    SearchItem {
        bvid: spec.bvid,
        aid: spec.aid,
        cid: spec.cid,
        title,
        raw_title,
        artist,
        artist_mid: spec.artist_mid,
        cover_url,
        duration_secs: spec.duration_secs,
        play_count: spec.play_count,
    }
}

fn parse_search_video_item(entry: &serde_json::Value) -> Option<SearchItem> {
    let bvid = json_nonempty_str(entry.get("bvid"))?.to_string();
    Some(make_search_item(SearchItemSpec {
        bvid,
        aid: entry.get("aid").and_then(|v| v.as_u64()).unwrap_or(0),
        cid: 0,
        raw_title_src: entry
            .get("title")
            .and_then(|v| v.as_str())
            .unwrap_or_default(),
        artist_opt: entry.get("author").and_then(|v| v.as_str()),
        artist_mid: entry.get("mid").and_then(|v| v.as_u64()).unwrap_or(0),
        cover_opt: entry.get("pic").and_then(|v| v.as_str()),
        duration_secs: entry
            .get("duration")
            .and_then(|v| v.as_str())
            .map(parse_duration_str)
            .unwrap_or(0),
        play_count: entry.get("play").and_then(|v| v.as_u64()).unwrap_or(0),
    }))
}

fn parse_hot_search_words(json: &serde_json::Value) -> Vec<String> {
    // `search/square` nests the list under `/data/trending/list`; the legacy hotword endpoint uses
    // a top-level `list` (or `/data/list`). Accept whichever shape is present.
    let candidates = [
        json.pointer("/data/trending/list"),
        json.get("list"),
        json.pointer("/data/list"),
    ];
    let mut words: Vec<String> = Vec::new();
    for list in candidates.into_iter().flatten() {
        let Some(arr) = list.as_array() else { continue };
        for item in arr {
            let word = item
                .get("keyword")
                .and_then(|v| v.as_str())
                .or_else(|| item.get("show_name").and_then(|v| v.as_str()))
                .map(str::trim)
                .filter(|w| !w.is_empty());
            if let Some(w) = word
                && !words.iter().any(|existing| existing == w)
            {
                words.push(w.to_string());
            }
        }
        if !words.is_empty() {
            break;
        }
    }
    words
}

fn parse_ranking_item(entry: &serde_json::Value) -> Option<SearchItem> {
    let bvid = json_nonempty_str(entry.get("bvid"))?.to_string();
    Some(make_search_item(SearchItemSpec {
        bvid,
        aid: entry.get("aid").and_then(|v| v.as_u64()).unwrap_or(0),
        cid: entry.get("cid").and_then(|v| v.as_u64()).unwrap_or(0),
        raw_title_src: entry
            .get("title")
            .and_then(|v| v.as_str())
            .unwrap_or_default(),
        artist_opt: entry.pointer("/owner/name").and_then(|v| v.as_str()),
        artist_mid: entry
            .pointer("/owner/mid")
            .and_then(|v| v.as_u64())
            .unwrap_or(0),
        cover_opt: entry.get("pic").and_then(|v| v.as_str()),
        duration_secs: entry.get("duration").and_then(|v| v.as_u64()).unwrap_or(0),
        play_count: entry
            .pointer("/stat/view")
            .and_then(|v| v.as_u64())
            .unwrap_or(0),
    }))
}

fn parse_music_channel_item(entry: &serde_json::Value) -> Option<SearchItem> {
    let bvid = json_nonempty_str(entry.get("bvid"))?.to_string();
    Some(make_search_item(SearchItemSpec {
        bvid,
        aid: entry.get("aid").and_then(|v| v.as_u64()).unwrap_or(0),
        cid: entry.get("cid").and_then(|v| v.as_u64()).unwrap_or(0),
        raw_title_src: entry
            .get("title")
            .and_then(|v| v.as_str())
            .unwrap_or_default(),
        artist_opt: json_nonempty_str(entry.pointer("/author/name"))
            .or_else(|| json_nonempty_str(entry.pointer("/owner/name"))),
        artist_mid: entry
            .pointer("/author/mid")
            .or_else(|| entry.pointer("/owner/mid"))
            .and_then(|v| v.as_u64())
            .unwrap_or(0),
        cover_opt: json_nonempty_str(entry.get("cover"))
            .or_else(|| json_nonempty_str(entry.get("pic"))),
        duration_secs: entry.get("duration").and_then(|v| v.as_u64()).unwrap_or(0),
        play_count: entry
            .pointer("/stat/view")
            .and_then(|v| v.as_u64())
            .unwrap_or(0),
    }))
}

fn parse_music_center_item(entry: &serde_json::Value) -> Option<SearchItem> {
    let (bvid, aid, cid) = if let Some(mv_bvid) = json_nonempty_str(entry.get("mv_bvid")) {
        (
            mv_bvid.to_string(),
            entry.get("mv_aid").and_then(|v| v.as_u64()).unwrap_or(0),
            0,
        )
    } else {
        let c_bvid = json_nonempty_str(entry.get("creation_bvid"))?;
        (
            c_bvid.to_string(),
            entry
                .get("creation_aid")
                .and_then(|v| v.as_u64())
                .unwrap_or(0),
            entry
                .get("creation_first_cid")
                .and_then(|v| v.as_u64())
                .unwrap_or(0),
        )
    };

    let music_title = json_nonempty_str(entry.get("music_title"))
        .or_else(|| json_nonempty_str(entry.get("creation_title")))
        .unwrap_or_default();
    let artist_opt = json_nonempty_str(entry.get("singer"))
        .or_else(|| json_nonempty_str(entry.get("creation_nickname")));
    let cover_opt = json_nonempty_str(entry.get("mv_cover"))
        .or_else(|| json_nonempty_str(entry.get("creation_cover")));
    let heat = entry.get("heat").and_then(|v| v.as_u64()).unwrap_or(0);
    let play_count = if heat > 0 {
        heat
    } else {
        entry
            .get("creation_play")
            .and_then(|v| v.as_u64())
            .unwrap_or(0)
    };

    Some(make_search_item(SearchItemSpec {
        bvid,
        aid,
        cid,
        raw_title_src: music_title,
        artist_opt,
        artist_mid: entry
            .get("creation_up")
            .and_then(|v| v.as_u64())
            .unwrap_or(0),
        cover_opt,
        duration_secs: entry
            .get("creation_duration")
            .and_then(|v| v.as_u64())
            .unwrap_or(0),
        play_count,
    }))
}

fn select_audio_stream(
    flac: Option<AudioStreamInfo>,
    mut aac: Vec<AudioStreamInfo>,
    quality: AudioQuality,
) -> Option<AudioStreamInfo> {
    if quality == AudioQuality::Highest
        && let Some(lossless) = flac
    {
        return Some(lossless);
    }

    aac.sort_by_key(|a| a.bandwidth);
    if aac.is_empty() {
        return flac;
    }

    match quality {
        AudioQuality::Highest | AudioQuality::High => aac.pop(),
        AudioQuality::Standard => {
            if let Some(pos) = aac.iter().position(|a| a.codec_id == 30232) {
                Some(aac.remove(pos))
            } else if aac.len() >= 2 {
                // Pick the lower-middle stream so Standard stays below High even when only two
                // AAC tiers are returned.
                Some(aac.remove((aac.len() - 1) / 2))
            } else {
                aac.pop()
            }
        }
        AudioQuality::Low => Some(aac.remove(0)),
    }
}

fn cdn_url_priority(url: &str) -> u8 {
    let host = url
        .split("://")
        .nth(1)
        .unwrap_or(url)
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    // Bilibili PCDN hosts (mcdn/szbdyd/bcache) frequently throttle or stall; prefer official
    // upos CDNs first.
    if host.contains("mcdn") || host.contains("szbdyd") || host.contains("bcache") {
        3
    } else if host.contains("upos-") {
        0
    } else if host.contains("bilivideo.") || host.contains("akamaized.") || host.contains("hdslb.")
    {
        1
    } else {
        2
    }
}

fn extract_dash_urls(obj: &serde_json::Value) -> Vec<String> {
    let mut urls = Vec::new();
    for key in ["baseUrl", "base_url"] {
        if let Some(u) = obj.get(key).and_then(|v| v.as_str())
            && !u.is_empty()
            && !urls.iter().any(|x| x == u)
        {
            urls.push(u.to_string());
        }
    }
    for key in ["backupUrl", "backup_url"] {
        if let Some(arr) = obj.get(key).and_then(|v| v.as_array()) {
            for b in arr {
                if let Some(u) = b.as_str()
                    && !u.is_empty()
                    && !urls.iter().any(|x| x == u)
                {
                    urls.push(u.to_string());
                }
            }
        }
    }
    urls.sort_by_key(|u| cdn_url_priority(u));
    urls
}

fn parse_fav_folder_entry(f: &serde_json::Value) -> FavFolder {
    FavFolder {
        id: f.get("id").and_then(|v| v.as_u64()).unwrap_or(0),
        title: f
            .get("title")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| t!("bili-default-fav-folder").to_string()),
        media_count: f.get("media_count").and_then(|v| v.as_u64()).unwrap_or(0) as u32,
        cover_url: f
            .get("cover")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(normalize_url),
    }
}

fn parse_fav_media_item(m: &serde_json::Value) -> Option<Track> {
    let title_raw = m.get("title").and_then(|v| v.as_str()).unwrap_or_default();
    if title_raw == "已失效视频" {
        return None;
    }
    let bvid = json_nonempty_str(m.get("bvid"))?.to_string();
    let item = make_search_item(SearchItemSpec {
        bvid,
        aid: m.get("id").and_then(|v| v.as_u64()).unwrap_or(0),
        cid: 0,
        raw_title_src: title_raw,
        artist_opt: m.pointer("/upper/name").and_then(|v| v.as_str()),
        artist_mid: m
            .pointer("/upper/mid")
            .and_then(|v| v.as_u64())
            .unwrap_or(0),
        cover_opt: m.get("cover").and_then(|v| v.as_str()),
        duration_secs: m.get("duration").and_then(|v| v.as_u64()).unwrap_or(0),
        play_count: 0,
    });
    Some(item.to_placeholder_track())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_hot_search_words() {
        let square: serde_json::Value = serde_json::json!({
            "code": 0,
            "data": { "trending": { "list": [
                { "keyword": "周杰伦" },
                { "show_name": "洛天依" },
                { "keyword": "周杰伦" },
                { "keyword": "  " }
            ] } }
        });
        assert_eq!(
            parse_hot_search_words(&square),
            vec!["周杰伦".to_string(), "洛天依".to_string()]
        );

        let legacy: serde_json::Value = serde_json::json!({
            "code": 0,
            "list": [{ "keyword": "YOASOBI" }, { "keyword": "LiSA" }]
        });
        assert_eq!(
            parse_hot_search_words(&legacy),
            vec!["YOASOBI".to_string(), "LiSA".to_string()]
        );

        assert!(parse_hot_search_words(&serde_json::json!({ "code": -1 })).is_empty());
    }

    #[test]
    fn test_parse_fav_import_input() {
        assert_eq!(
            parse_fav_import_input(
                "https://space.bilibili.com/12345/favlist?fid=987654321&ftype=create"
            ),
            Some(FavImportInput::FolderId(987654321))
        );
        assert_eq!(
            parse_fav_import_input("https://www.bilibili.com/medialist/detail/ml555666"),
            Some(FavImportInput::FolderId(555666))
        );
        assert_eq!(
            parse_fav_import_input("ml555666"),
            Some(FavImportInput::FolderId(555666))
        );
        assert_eq!(
            parse_fav_import_input("987654321"),
            Some(FavImportInput::FolderId(987654321))
        );
        assert_eq!(
            parse_fav_import_input("https://space.bilibili.com/123456"),
            Some(FavImportInput::UserMid(123456))
        );
        assert_eq!(
            parse_fav_import_input("uid:123456"),
            Some(FavImportInput::UserMid(123456))
        );
        assert_eq!(
            parse_fav_import_input("https://evilspace.bilibili.com/12345"),
            None
        );
        assert_eq!(
            parse_fav_import_input("https://space.bilibili.com.evil.com/12345"),
            None
        );
        assert_eq!(
            parse_fav_import_input("收藏夹ml555666"),
            Some(FavImportInput::FolderId(555666))
        );
    }

    #[test]
    fn test_parse_video_input() {
        assert_eq!(
            parse_video_input("BV1GJ411x7h7"),
            Some(VideoInput::Bvid("BV1GJ411x7h7".to_string()))
        );
        assert_eq!(
            parse_video_input("https://www.bilibili.com/video/BV1xx411c7mD/?p=2"),
            Some(VideoInput::Bvid("BV1xx411c7mD".to_string()))
        );
        assert_eq!(parse_video_input("av170001"), Some(VideoInput::Aid(170001)));
        assert_eq!(
            parse_video_input("https://b23.tv/abc123"),
            Some(VideoInput::ShortUrl("https://b23.tv/abc123".to_string()))
        );
        assert_eq!(
            parse_video_input("bv1GJ411x7h7"),
            Some(VideoInput::Bvid("BV1GJ411x7h7".to_string()))
        );
        assert_eq!(parse_video_input("周杰伦 晴天"), None);
        assert_eq!(
            parse_video_input("分享视频BV1xx411c7mD给你"),
            Some(VideoInput::Bvid("BV1xx411c7mD".to_string()))
        );
        assert_eq!(
            parse_video_input("视频av170001"),
            Some(VideoInput::Aid(170001))
        );
    }

    #[test]
    fn test_parse_music_center_period_and_item() {
        let periods = serde_json::json!({
            "data": {
                "list": {
                    "2023": [{ "ID": 38, "priod": 29, "publish_time": 1672394399 }],
                    "2026": [{ "ID": 457, "priod": 235, "publish_time": 1765000000 }]
                }
            }
        });
        let all = parse_all_music_center_periods(&periods);
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].list_id, 457);
        assert_eq!(all[0].period, 235);
        assert_eq!(all[1].list_id, 38);

        let entry = serde_json::json!({
            "music_title": "Ditto",
            "singer": "NewJeans",
            "mv_aid": 989476603,
            "mv_bvid": "BV1P44y1d71r",
            "mv_cover": "http://i0.hdslb.com/a.jpg",
            "heat": 6443718,
            "creation_duration": 185
        });
        let item = parse_music_center_item(&entry).expect("parsed item");
        assert_eq!(item.bvid, "BV1P44y1d71r");
        assert_eq!(item.cid, 0);
        assert_eq!(item.title, "Ditto");
        assert_eq!(item.artist, "NewJeans");
        assert_eq!(item.cover_url, "https://i0.hdslb.com/a.jpg");
        assert_eq!(item.play_count, 6443718);

        let ch_entry = serde_json::json!({
            "aid": 117630614642512u64,
            "bvid": "BV1dXsz6iE6R",
            "cid": 43677713147u64,
            "title": "测试音乐推荐",
            "cover": "http://i1.hdslb.com/bfs/archive/test.jpg",
            "duration": 240,
            "stat": { "view": 12345 },
            "author": { "mid": 999, "name": "音乐UP" }
        });
        let ch = parse_music_channel_item(&ch_entry).expect("parsed channel item");
        assert_eq!(ch.bvid, "BV1dXsz6iE6R");
        assert_eq!(ch.cid, 43677713147);
        assert_eq!(ch.artist, "音乐UP");
        assert_eq!(ch.duration_secs, 240);
        assert_eq!(ch.play_count, 12345);
    }

    #[test]
    fn test_select_audio_stream_respects_quality() {
        let mk = |id, bw, label: &str| AudioStreamInfo {
            urls: vec![format!("https://cdn/{id}")],
            bandwidth: bw,
            codec_id: id,
            quality_label: label.to_string(),
            mime_type: "audio/mp4".to_string(),
        };
        let flac = mk(30251, 1_100_000, "FLAC");
        let aacs = vec![
            mk(30216, 64_000, "64k"),
            mk(30232, 132_000, "132k"),
            mk(30280, 192_000, "192k"),
        ];

        assert_eq!(
            select_audio_stream(Some(flac.clone()), aacs.clone(), AudioQuality::Highest)
                .unwrap()
                .codec_id,
            30251
        );
        assert_eq!(
            select_audio_stream(Some(flac.clone()), aacs.clone(), AudioQuality::High)
                .unwrap()
                .codec_id,
            30280
        );
        assert_eq!(
            select_audio_stream(Some(flac.clone()), aacs.clone(), AudioQuality::Standard)
                .unwrap()
                .codec_id,
            30232
        );
        assert_eq!(
            select_audio_stream(Some(flac.clone()), aacs, AudioQuality::Low)
                .unwrap()
                .codec_id,
            30216
        );

        // With only two AAC tiers and no 30232, Standard must pick the lower stream rather than
        // the highest one.
        let two = vec![mk(30216, 64_000, "64k"), mk(30280, 192_000, "192k")];
        assert_eq!(
            select_audio_stream(None, two, AudioQuality::Standard)
                .unwrap()
                .codec_id,
            30216
        );
    }

    #[test]
    fn test_parse_fav_folder_entry() {
        let j = serde_json::json!({
            "id": 1182306172u64,
            "title": "ACG 音乐",
            "media_count": 42,
            "cover": "http://i0.hdslb.com/bfs/space/cover.png"
        });
        let f = parse_fav_folder_entry(&j);
        assert_eq!(f.id, 1182306172);
        assert_eq!(f.title, "ACG 音乐");
        assert_eq!(f.media_count, 42);
        assert_eq!(
            f.cover_url.as_deref(),
            Some("https://i0.hdslb.com/bfs/space/cover.png")
        );
    }

    #[test]
    fn test_host_is_allowed_bili_url_blocks_backslash_and_userinfo_bypass() {
        let check = |s: &str| reqwest::Url::parse(s).is_ok_and(|u| host_is_allowed_bili_url(&u));
        assert!(check("https://b23.tv/abc123"));
        assert!(check("https://www.bilibili.com/video/BV1x"));
        assert!(check("https://bilibili.com/video/BV1x"));
        assert!(!check("https://evil.com\\.bilibili.com/"));
        assert!(!check("https://user@bilibili.com/video/BV1x"));
        assert!(!check("https://notbilibili.com/video/BV1x"));
        assert!(!check("http://b23.tv/abc123"));
        assert!(!check("javascript:alert(1)"));
    }

    #[test]
    fn test_extract_dash_urls_deprioritizes_pcdn() {
        let obj = serde_json::json!({
            "baseUrl": "https://xy123mcdn.bilivideo.cn/v1/resource/audio.m4s",
            "backupUrl": [
                "https://upos-sz-mirrorali.bilivideo.com/upgcxcode/audio.m4s",
                "https://upos-sz-mirrorhw.bilivideo.com/upgcxcode/audio.m4s"
            ]
        });
        let urls = extract_dash_urls(&obj);
        assert_eq!(urls.len(), 3);
        assert!(urls[0].contains("upos-sz-mirrorali"));
        assert!(urls[1].contains("upos-sz-mirrorhw"));
        assert!(urls[2].contains("mcdn.bilivideo.cn"));
    }
}
