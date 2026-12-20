//! Bilibili HTTP client, cookie jar, WBI key cache, and request helpers.

pub mod api;
pub mod auth;
pub mod wbi;

use anyhow::{Result, bail};
use cpui::t;
use reqwest::header::{COOKIE, HeaderMap, HeaderValue, ORIGIN, REFERER, USER_AGENT};
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};
use tokio::sync::Mutex;

use crate::models::{BiliUser, is_allowed_cover_url, normalize_url};

pub const DEFAULT_UA: &str = concat!(
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 ",
    "(KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36"
);
pub const BILI_REFERER: &str = "https://www.bilibili.com/";

#[derive(Clone, Debug)]
pub(crate) struct WbiKeys {
    img_key: String,
    sub_key: String,
    fetched_at: Instant,
}

#[derive(Deserialize)]
struct SpiResp {
    data: Option<SpiData>,
}

#[derive(Deserialize)]
struct SpiData {
    b_3: Option<String>,
    b_4: Option<String>,
}

struct CookieStore {
    map: HashMap<String, String>,
    header_cache: String,
}

fn is_valid_cookie_name(name: &str) -> bool {
    !name.is_empty()
        && name.bytes().all(|b| {
            b.is_ascii()
                && !b.is_ascii_control()
                && !b.is_ascii_whitespace()
                && !matches!(
                    b,
                    b'(' | b')'
                        | b'<'
                        | b'>'
                        | b'@'
                        | b','
                        | b';'
                        | b':'
                        | b'\\'
                        | b'"'
                        | b'/'
                        | b'['
                        | b']'
                        | b'?'
                        | b'='
                        | b'{'
                        | b'}'
                )
        })
}

fn is_valid_cookie_value(value: &str) -> bool {
    value
        .bytes()
        .all(|b| (0x21..=0x7e).contains(&b) && !matches!(b, b'"' | b',' | b';' | b'\\'))
}

fn format_cookie_header(map: &HashMap<String, String>) -> String {
    map.iter()
        .filter(|(k, v)| is_valid_cookie_name(k) && !v.is_empty() && is_valid_cookie_value(v))
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("; ")
}

/// Interprets the login flag of a `/x/web-interface/nav` response.
///
/// A `code: 0` body without a boolean `data.isLogin` is treated as an invalid response rather
/// than "logged out", so a malformed or proxied response cannot silently erase credentials.
fn parse_nav_is_login(json: &serde_json::Value, code: i64) -> Result<bool> {
    match json.pointer("/data/isLogin").and_then(|v| v.as_bool()) {
        Some(is_login) => Ok(is_login),
        None if code == -101 => Ok(false),
        None => bail!(
            "{}",
            t!("err-bili-nav-invalid", err = "missing data.isLogin")
        ),
    }
}

impl CookieStore {
    fn new(map: HashMap<String, String>) -> Self {
        let mut store = Self {
            map,
            header_cache: String::new(),
        };
        store.rebuild_cache();
        store
    }

    fn rebuild_cache(&mut self) {
        self.header_cache = format_cookie_header(&self.map);
    }
}

#[derive(Clone)]
pub struct BiliClient {
    http: reqwest::Client,
    plain_http: reqwest::Client,
    no_redirect_http: reqwest::Client,
    cover_http: reqwest::Client,
    cookies: Arc<RwLock<CookieStore>>,
    wbi_keys: Arc<RwLock<Option<WbiKeys>>>,
    buvid_lock: Arc<Mutex<()>>,
    buvid_last_fail: Arc<Mutex<Option<Instant>>>,
    wbi_lock: Arc<Mutex<()>>,
    // Incremented whenever auth cookies are replaced or cleared. Requests capture this before
    // sending and discard their `Set-Cookie` absorption if it changed meanwhile, so an in-flight
    // request from before a login/logout cannot resurrect stale auth cookies.
    auth_gen: Arc<AtomicU64>,
}

impl BiliClient {
    pub fn new(initial_cookies: HashMap<String, String>) -> Result<Self> {
        let mut headers = HeaderMap::new();
        headers.insert(USER_AGENT, HeaderValue::from_static(DEFAULT_UA));
        headers.insert(REFERER, HeaderValue::from_static(BILI_REFERER));
        headers.insert(ORIGIN, HeaderValue::from_static("https://www.bilibili.com"));

        let http = reqwest::Client::builder()
            .default_headers(headers.clone())
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(20))
            .timeout(Duration::from_secs(25))
            .build()
            .map_err(|err| {
                let detail = err.to_string();
                anyhow::anyhow!("{}", t!("err-bili-client-init", err = detail.as_str()))
            })?;

        let plain_http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(8))
            .read_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(20))
            .build()
            .map_err(|err| {
                let detail = err.to_string();
                anyhow::anyhow!("{}", t!("err-bili-client-init", err = detail.as_str()))
            })?;

        let no_redirect_http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(8))
            .read_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(15))
            .build()
            .map_err(|err| {
                let detail = err.to_string();
                anyhow::anyhow!("{}", t!("err-bili-client-init", err = detail.as_str()))
            })?;

        let cover_http = reqwest::Client::builder()
            .default_headers(headers)
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(20))
            .timeout(Duration::from_secs(25))
            .redirect(reqwest::redirect::Policy::custom(|attempt| {
                if attempt.previous().len() >= 5 {
                    return attempt.error("Too many cover redirects");
                }
                if !is_allowed_cover_url(attempt.url().as_str()) {
                    return attempt.error("Cover redirect target is not allowed");
                }
                attempt.follow()
            }))
            .build()
            .map_err(|err| {
                let detail = err.to_string();
                anyhow::anyhow!("{}", t!("err-bili-client-init", err = detail.as_str()))
            })?;

        Ok(Self {
            http,
            plain_http,
            no_redirect_http,
            cover_http,
            cookies: Arc::new(RwLock::new(CookieStore::new(initial_cookies))),
            wbi_keys: Arc::new(RwLock::new(None)),
            buvid_lock: Arc::new(Mutex::new(())),
            buvid_last_fail: Arc::new(Mutex::new(None)),
            wbi_lock: Arc::new(Mutex::new(())),
            auth_gen: Arc::new(AtomicU64::new(0)),
        })
    }

    pub fn http(&self) -> &reqwest::Client {
        &self.http
    }

    pub fn plain_http(&self) -> &reqwest::Client {
        &self.plain_http
    }

    pub fn cover_http(&self) -> &reqwest::Client {
        &self.cover_http
    }

    pub(crate) fn no_redirect_http(&self) -> &reqwest::Client {
        &self.no_redirect_http
    }

    #[must_use]
    pub fn cookie_header_sync(&self) -> String {
        self.cookies
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .header_cache
            .clone()
    }

    #[must_use]
    pub fn export_cookies_sync(&self) -> HashMap<String, String> {
        self.cookies
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .map
            .clone()
    }

    pub fn replace_auth_cookies_sync(&self, new_cookies: HashMap<String, String>) {
        self.auth_gen.fetch_add(1, Ordering::AcqRel);
        {
            let mut guard = self
                .cookies
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            Self::remove_auth_keys(&mut guard.map);
            for (k, v) in new_cookies {
                guard.map.insert(k, v);
            }
            guard.rebuild_cache();
        }
        *self
            .wbi_keys
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }

    fn remove_auth_keys(map: &mut HashMap<String, String>) {
        map.remove("SESSDATA");
        map.remove("bili_jct");
        map.remove("DedeUserID");
        map.remove("DedeUserID__ckMd5");
        map.remove("sid");
    }

    pub fn clear_auth_cookies_sync(&self) {
        self.auth_gen.fetch_add(1, Ordering::AcqRel);
        let had_auth = {
            let mut guard = self
                .cookies
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let had_auth = [
                "SESSDATA",
                "bili_jct",
                "DedeUserID",
                "DedeUserID__ckMd5",
                "sid",
            ]
            .iter()
            .any(|key| guard.map.contains_key(*key));
            Self::remove_auth_keys(&mut guard.map);
            guard.rebuild_cache();
            had_auth
        };
        // Keep freshly fetched WBI keys when there was no authenticated session to clear; a
        // logged-out startup probe would otherwise discard the keys it just obtained.
        if had_auth {
            *self
                .wbi_keys
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        }
    }

    pub fn csrf_token(&self) -> Option<String> {
        self.cookies
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .map
            .get("bili_jct")
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    }

    pub(crate) async fn post_form_with_cookies(
        &self,
        url: &str,
        form: &[(&str, &str)],
    ) -> Result<reqwest::Response> {
        self.ensure_buvid().await;
        let auth_gen = self.auth_gen.load(Ordering::Acquire);
        let cookie = self.cookie_header_sync();
        let mut req = self.http.post(url).form(form);
        if !cookie.is_empty() {
            req = req.header(COOKIE, cookie);
        }
        let resp = req.send().await.map_err(|err| {
            let detail = err.to_string();
            anyhow::anyhow!("{}", t!("err-bili-request-failed", err = detail.as_str()))
        })?;
        self.absorb_set_cookies(&resp, auth_gen);
        Ok(resp)
    }

    pub(crate) async fn fetch_with_cookies(
        &self,
        url: &str,
        params: &[(String, String)],
    ) -> Result<reqwest::Response> {
        self.fetch_with_cookies_and_referer(url, params, None).await
    }

    pub(crate) async fn fetch_with_cookies_and_referer(
        &self,
        url: &str,
        params: &[(String, String)],
        referer: Option<&str>,
    ) -> Result<reqwest::Response> {
        self.ensure_buvid().await;
        let auth_gen = self.auth_gen.load(Ordering::Acquire);
        let cookie = self.cookie_header_sync();
        let mut req = self.http.get(url);
        if !params.is_empty() {
            req = req.query(params);
        }
        if let Some(r) = referer {
            req = req.header(REFERER, r);
        }
        if !cookie.is_empty() {
            req = req.header(COOKIE, cookie);
        }
        let resp = req.send().await.map_err(|err| {
            let detail = err.to_string();
            anyhow::anyhow!("{}", t!("err-bili-request-failed", err = detail.as_str()))
        })?;
        self.absorb_set_cookies(&resp, auth_gen);
        Ok(resp)
    }

    pub(crate) fn absorb_set_cookies(&self, resp: &reqwest::Response, auth_gen: u64) {
        let updates = collect_set_cookies(resp);
        if updates.is_empty() {
            return;
        }
        let mut guard = self
            .cookies
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Re-check under the cookie write lock: otherwise a concurrent login/logout can bump
        // `auth_gen` and replace auth cookies between the check and the insert below.
        if self.auth_gen.load(Ordering::Acquire) != auth_gen {
            return;
        }
        for (k, v) in updates {
            match v {
                Some(val) => {
                    guard.map.insert(k, val);
                }
                None => {
                    guard.map.remove(&k);
                }
            }
        }
        guard.rebuild_cache();
    }

    fn has_both_buvids(&self) -> bool {
        let guard = self
            .cookies
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.map.get("buvid3").is_some_and(|v| !v.is_empty())
            && guard.map.get("buvid4").is_some_and(|v| !v.is_empty())
    }

    pub async fn ensure_buvid(&self) {
        if self.has_both_buvids() {
            return;
        }
        if let Some(last_fail) = *self.buvid_last_fail.lock().await
            && last_fail.elapsed() < Duration::from_secs(60)
        {
            return;
        }
        let _lock = self.buvid_lock.lock().await;
        if self.has_both_buvids() {
            return;
        }
        if let Some(last_fail) = *self.buvid_last_fail.lock().await
            && last_fail.elapsed() < Duration::from_secs(60)
        {
            return;
        }

        let auth_gen = self.auth_gen.load(Ordering::Acquire);
        let ok = if let Ok(resp) = self
            .http
            .get("https://api.bilibili.com/x/frontend/finger/spi")
            .send()
            .await
            && resp.status().is_success()
        {
            // `/finger/spi` also sets companion fingerprint cookies (such as `b_nut`) via
            // `Set-Cookie`; absorb them before consuming the response body.
            self.absorb_set_cookies(&resp, auth_gen);
            if let Ok(parsed) = resp.json::<SpiResp>().await
                && let Some(data) = parsed.data
                && let (Some(b3), Some(b4)) = (
                    data.b_3
                        .filter(|s| is_valid_cookie_value(s.trim()))
                        .map(|s| s.trim().to_string()),
                    data.b_4
                        .filter(|s| is_valid_cookie_value(s.trim()))
                        .map(|s| s.trim().to_string()),
                )
            {
                let mut guard = self
                    .cookies
                    .write()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                // Re-check under the cookie write lock so a slow `/finger/spi` response cannot
                // overwrite device cookies that a concurrent login/logout just replaced.
                if self.auth_gen.load(Ordering::Acquire) != auth_gen {
                    return;
                }
                // Replace both identifiers together so stale and fresh buvid values never mix.
                guard.map.remove("buvid3");
                guard.map.remove("buvid4");
                guard.map.insert("buvid3".to_string(), b3);
                guard.map.insert("buvid4".to_string(), b4);
                guard
                    .map
                    .entry("b_nut".to_string())
                    .or_insert_with(|| crate::storage::now_unix_secs().to_string());
                guard.rebuild_cache();
                true
            } else {
                false
            }
        } else {
            false
        };
        *self.buvid_last_fail.lock().await = (!ok).then(Instant::now);
    }

    async fn fetch_nav_raw(
        &self,
        cookie: &str,
        absorb: bool,
        auth_gen: u64,
    ) -> Result<(Option<BiliUser>, Option<WbiKeys>)> {
        let mut req = self
            .http
            .get("https://api.bilibili.com/x/web-interface/nav");
        if !cookie.is_empty() {
            req = req.header(COOKIE, cookie);
        }

        let resp = req.send().await.map_err(|err| {
            let detail = err.to_string();
            anyhow::anyhow!("{}", t!("err-bili-nav-request", err = detail.as_str()))
        })?;
        if absorb {
            self.absorb_set_cookies(&resp, auth_gen);
        }
        if !resp.status().is_success() {
            let status = resp.status().to_string();
            bail!("{}", t!("err-bili-nav-http", status = status.as_str()));
        }
        let json: serde_json::Value = resp.json().await.map_err(|err| {
            let detail = err.to_string();
            anyhow::anyhow!("{}", t!("err-bili-nav-invalid", err = detail.as_str()))
        })?;
        let code = json.get("code").and_then(|v| v.as_i64()).unwrap_or(-1);
        if !matches!(code, 0 | -101) {
            let msg = json
                .get("message")
                .and_then(|v| v.as_str())
                .unwrap_or_default();
            bail!("{}", t!("err-bili-nav-api", code = code, msg = msg));
        }

        let keys = json.pointer("/data/wbi_img").and_then(|wbi_img| {
            let img_url = wbi_img
                .get("img_url")
                .and_then(|v| v.as_str())
                .unwrap_or_default();
            let sub_url = wbi_img
                .get("sub_url")
                .and_then(|v| v.as_str())
                .unwrap_or_default();
            if img_url.is_empty() || sub_url.is_empty() {
                return None;
            }
            let img_key = wbi::extract_key_from_url(img_url);
            let sub_key = wbi::extract_key_from_url(sub_url);
            if img_key.len() < 32 || sub_key.len() < 32 {
                return None;
            }
            Some(WbiKeys {
                img_key,
                sub_key,
                fetched_at: Instant::now(),
            })
        });

        let is_login = parse_nav_is_login(&json, code)?;

        let user = if is_login {
            let mid = json
                .pointer("/data/mid")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            let uname = json
                .pointer("/data/uname")
                .and_then(|v| v.as_str())
                .map(str::to_string)
                .unwrap_or_else(|| t!("bili-default-user").to_string());
            let face = json
                .pointer("/data/face")
                .and_then(|v| v.as_str())
                .map(normalize_url)
                .unwrap_or_default();
            let is_vip = json
                .pointer("/data/vipStatus")
                .and_then(|v| v.as_i64())
                .unwrap_or(0)
                == 1;
            Some(BiliUser {
                mid,
                uname,
                face,
                is_vip,
            })
        } else {
            None
        };

        Ok((user, keys))
    }

    /// Probes `/x/web-interface/nav` with candidate cookies without replacing auth cookies in
    /// `self.cookies` (device fingerprint cookies may still be seeded by `ensure_buvid`).
    pub(crate) async fn verify_nav_cookies(
        &self,
        candidate: &HashMap<String, String>,
    ) -> Result<(Option<BiliUser>, Option<WbiKeys>)> {
        self.ensure_buvid().await;
        let mut merged = {
            let guard = self
                .cookies
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut m = HashMap::new();
            for k in ["buvid3", "buvid4", "b_nut", "b_lsid", "_uuid"] {
                if let Some(v) = guard.map.get(k) {
                    m.insert(k.to_string(), v.clone());
                }
            }
            m
        };
        for (k, v) in candidate {
            merged.insert(k.clone(), v.clone());
        }
        let header = format_cookie_header(&merged);
        let auth_gen = self.auth_gen.load(Ordering::Acquire);
        self.fetch_nav_raw(&header, false, auth_gen).await
    }

    pub(crate) fn set_wbi_keys_sync(&self, keys: WbiKeys) {
        *self
            .wbi_keys
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(keys);
    }

    /// Clears cached WBI keys only when they still match the keys used to sign the failed
    /// request, so a late `-403`/`-352` cannot discard keys another request already refreshed.
    pub(crate) fn invalidate_wbi_keys_if_unchanged_sync(&self, used: &WbiKeys) {
        let mut guard = self
            .wbi_keys
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.as_ref().is_some_and(|current| {
            current.fetched_at == used.fetched_at
                && current.img_key == used.img_key
                && current.sub_key == used.sub_key
        }) {
            *guard = None;
        }
    }

    fn cached_wbi_keys_sync(&self) -> Option<WbiKeys> {
        let guard = self
            .wbi_keys
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard
            .as_ref()
            .filter(|k| k.fetched_at.elapsed() < Duration::from_secs(1800))
            .cloned()
    }

    pub async fn fetch_nav_and_refresh_wbi(&self) -> Result<Option<BiliUser>> {
        self.ensure_buvid().await;
        let auth_gen = self.auth_gen.load(Ordering::Acquire);
        let cookie = self.cookie_header_sync();
        let (user, keys) = self.fetch_nav_raw(&cookie, true, auth_gen).await?;
        if let Some(k) = keys {
            self.set_wbi_keys_sync(k);
        }
        Ok(user)
    }

    async fn load_wbi_keys(&self) -> Result<WbiKeys> {
        if let Some(k) = self.cached_wbi_keys_sync() {
            return Ok(k);
        }
        let _lock = self.wbi_lock.lock().await;
        if let Some(k) = self.cached_wbi_keys_sync() {
            return Ok(k);
        }
        self.ensure_buvid().await;
        let auth_gen = self.auth_gen.load(Ordering::Acquire);
        let cookie = self.cookie_header_sync();
        let (_user, keys) = self.fetch_nav_raw(&cookie, true, auth_gen).await?;
        let keys = keys.ok_or_else(|| anyhow::anyhow!("{}", t!("err-bili-wbi-missing")))?;
        self.set_wbi_keys_sync(keys.clone());
        Ok(keys)
    }

    pub(crate) async fn sign_params_with_keys(
        &self,
        params: Vec<(String, String)>,
    ) -> Result<(Vec<(String, String)>, WbiKeys)> {
        let keys = self.load_wbi_keys().await?;
        let signed = wbi::sign_wbi_params(params, &keys.img_key, &keys.sub_key, None);
        Ok((signed, keys))
    }
}

pub(crate) fn collect_set_cookies(resp: &reqwest::Response) -> Vec<(String, Option<String>)> {
    let now_unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    collect_set_cookies_at(resp.headers(), now_unix)
}

fn collect_set_cookies_at(
    headers: &reqwest::header::HeaderMap,
    now_unix: i64,
) -> Vec<(String, Option<String>)> {
    let mut updates: Vec<(String, Option<String>)> = Vec::new();
    for val in headers.get_all(reqwest::header::SET_COOKIE) {
        let Ok(s) = val.to_str() else {
            continue;
        };
        let mut parts = s.split(';');
        let Some(pair) = parts.next() else {
            continue;
        };
        let Some((k, v)) = pair.split_once('=') else {
            continue;
        };
        let k = k.trim();
        let v = v.trim();
        if !is_valid_cookie_name(k) {
            continue;
        }
        // Evaluate deletion attributes before the value: expired cookies may carry a non-empty
        // placeholder value and must still be removed. Positive `Max-Age` wins over `Expires`
        // per RFC 6265 ordering.
        let mut max_age_deletes: Option<bool> = None;
        let mut expires_deletes: Option<bool> = None;
        for attr in parts {
            let Some((ak, av)) = attr.split_once('=') else {
                continue;
            };
            let ak = ak.trim();
            let av = av.trim();
            if ak.eq_ignore_ascii_case("max-age") {
                if let Ok(seconds) = av.parse::<i64>() {
                    max_age_deletes = Some(seconds <= 0);
                }
            } else if ak.eq_ignore_ascii_case("expires")
                && let Some(ts) = parse_http_date_unix(av)
            {
                expires_deletes = Some(ts <= now_unix);
            }
        }
        let deletes = max_age_deletes.or(expires_deletes).unwrap_or(false);
        if deletes {
            updates.push((k.to_string(), None));
            continue;
        }
        // RFC 6265 allows a cookie-value wrapped in double quotes; strip them before validation
        // so quoted deletions and quoted values are handled instead of being dropped.
        let unquoted = v
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .unwrap_or(v);
        if !unquoted.is_empty() && is_valid_cookie_value(unquoted) {
            updates.push((k.to_string(), Some(unquoted.to_string())));
        }
    }
    updates
}

/// Parses an RFC 1123 HTTP date (`Wed, 21 Oct 2015 07:28:00 GMT`) into Unix seconds.
fn parse_http_date_unix(value: &str) -> Option<i64> {
    let mut parts = value.split_whitespace();
    let _weekday = parts.next()?;
    let day: i64 = parts.next()?.parse().ok()?;
    let month = match parts.next()?.to_ascii_lowercase().as_str() {
        "jan" => 1,
        "feb" => 2,
        "mar" => 3,
        "apr" => 4,
        "may" => 5,
        "jun" => 6,
        "jul" => 7,
        "aug" => 8,
        "sep" => 9,
        "oct" => 10,
        "nov" => 11,
        "dec" => 12,
        _ => return None,
    };
    let year: i64 = parts.next()?.parse().ok()?;
    let mut clock = parts.next()?.split(':');
    let hour: i64 = clock.next()?.parse().ok()?;
    let minute: i64 = clock.next()?.parse().ok()?;
    let second: i64 = clock.next()?.parse().ok()?;
    let leap_year = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let days_in_month = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap_year => 29,
        2 => 28,
        _ => 0,
    };
    if clock.next().is_some() {
        return None;
    }
    match parts.next() {
        Some(tz) if tz.eq_ignore_ascii_case("GMT") || tz.eq_ignore_ascii_case("UTC") => {}
        Some(_) => return None,
        None => {}
    }
    if parts.next().is_some()
        || !(1..=days_in_month).contains(&day)
        || !(1970..=9999).contains(&year)
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&minute)
        || !(0..=60).contains(&second)
    {
        return None;
    }
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400 + hour * 3_600 + minute * 60 + second)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_http_date_unix_validates_components() {
        assert_eq!(
            parse_http_date_unix("Thu, 01 Jan 1970 00:00:00 GMT"),
            Some(0)
        );
        assert_eq!(
            parse_http_date_unix("Wed, 21 Oct 2015 07:28:00 GMT"),
            Some(1_445_412_480)
        );
        assert_eq!(parse_http_date_unix("bad date"), None);
        assert_eq!(parse_http_date_unix("Mon, 01 Jan 1970 24:00:00 GMT"), None);
        assert_eq!(
            parse_http_date_unix("Mon, 01 Jan 1970 00:00:00 GMT extra"),
            None
        );
        assert_eq!(parse_http_date_unix("Mon, 00 Jan 1970 00:00:00 GMT"), None);
        assert_eq!(parse_http_date_unix("Mon, 01 Foo 1970 00:00:00 GMT"), None);
        assert_eq!(parse_http_date_unix("Mon, 01 Jan 99999 00:00:00 GMT"), None);
        assert_eq!(parse_http_date_unix("Mon, 31 Feb 2020 00:00:00 GMT"), None);
        assert_eq!(parse_http_date_unix("Mon, 31 Feb 2024 00:00:00 GMT"), None);
        assert_eq!(
            parse_http_date_unix("Thu, 29 Feb 2024 00:00:00 GMT"),
            Some(1_709_164_800)
        );
        // Only GMT/UTC is accepted; other zones are rejected rather than misread as UTC.
        assert_eq!(parse_http_date_unix("Wed, 21 Oct 2015 07:28:00 PST"), None);
    }

    #[test]
    fn test_collect_set_cookies_empty_value_deletion() {
        use reqwest::header::{HeaderMap, HeaderValue, SET_COOKIE};

        fn updates(values: &[&'static str], now_unix: i64) -> Vec<(String, Option<String>)> {
            let mut headers = HeaderMap::new();
            for value in values {
                headers.append(SET_COOKIE, HeaderValue::from_static(value));
            }
            collect_set_cookies_at(&headers, now_unix)
        }

        let now = 1_600_000_000;
        assert!(updates(&["SESSDATA="], now).is_empty());
        assert!(updates(&["SESSDATA=\"\""], now).is_empty());
        assert!(updates(&["SESSDATA=; Path=/"], now).is_empty());
        assert_eq!(
            updates(&["SESSDATA=; Max-Age=0"], now),
            vec![("SESSDATA".to_string(), None)]
        );
        assert_eq!(
            updates(&["SESSDATA=; Max-Age=-1"], now),
            vec![("SESSDATA".to_string(), None)]
        );
        assert_eq!(
            updates(&["SESSDATA=; Expires=Wed, 21 Oct 2015 07:28:00 GMT"], now),
            vec![("SESSDATA".to_string(), None)]
        );
        assert_eq!(
            updates(&["SESSDATA=old; Max-Age=0"], now),
            vec![("SESSDATA".to_string(), None)]
        );
        assert_eq!(
            updates(
                &["SESSDATA=old; Expires=Wed, 21 Oct 2015 07:28:00 GMT"],
                now
            ),
            vec![("SESSDATA".to_string(), None)]
        );
        assert!(updates(&["SESSDATA=; Expires=Thu, 01 Jan 2099 00:00:00 GMT"], now).is_empty());
        // A positive Max-Age overrides an already-expired Expires.
        assert_eq!(
            updates(
                &["SESSDATA=fresh; Max-Age=3600; Expires=Wed, 21 Oct 2015 07:28:00 GMT"],
                now
            ),
            vec![("SESSDATA".to_string(), Some("fresh".to_string()))]
        );
        // A non-positive Max-Age overrides a future Expires.
        assert_eq!(
            updates(
                &["SESSDATA=old; Max-Age=0; Expires=Thu, 01 Jan 2099 00:00:00 GMT"],
                now
            ),
            vec![("SESSDATA".to_string(), None)]
        );
        assert_eq!(
            updates(&["SESSDATA=abc; Path=/"], now),
            vec![("SESSDATA".to_string(), Some("abc".to_string()))]
        );
        assert!(updates(&["SESSDATA=abc; DedeUserID=1"], now).len() == 1);
        assert!(updates(&["SESSDATA=bad value"], now).is_empty());
        // RFC 6265 quoted values: quoted deletions must still delete, quoted values are unwrapped.
        assert_eq!(
            updates(&["SESSDATA=\"\"; Max-Age=0"], now),
            vec![("SESSDATA".to_string(), None)]
        );
        assert_eq!(
            updates(&["SESSDATA=\"quoted\"; Path=/"], now),
            vec![("SESSDATA".to_string(), Some("quoted".to_string()))]
        );
    }

    #[test]
    fn test_cookie_header_filters_invalid_names_and_values() {
        let mut map = HashMap::new();
        map.insert("SESSDATA".to_string(), "ok%2Ctoken".to_string());
        map.insert("bili_jct".to_string(), "abc; DedeUserID=1".to_string());
        map.insert("bad key".to_string(), "value".to_string());
        map.insert("empty".to_string(), String::new());
        let header = format_cookie_header(&map);
        assert_eq!(header, "SESSDATA=ok%2Ctoken");
    }

    #[test]
    fn test_parse_nav_is_login_rejects_missing_flag() {
        assert!(
            parse_nav_is_login(
                &serde_json::json!({"code": 0, "data": {"isLogin": true}}),
                0
            )
            .unwrap()
        );
        assert!(!parse_nav_is_login(&serde_json::json!({"code": -101, "data": {}}), -101).unwrap());
        assert!(parse_nav_is_login(&serde_json::json!({"code": 0, "data": {}}), 0).is_err());
        assert!(parse_nav_is_login(&serde_json::json!({"code": 0}), 0).is_err());
    }

    #[test]
    fn test_has_both_buvids_requires_non_empty_values() {
        let empty = BiliClient::new(HashMap::from([
            ("buvid3".to_string(), String::new()),
            ("buvid4".to_string(), "value".to_string()),
        ]))
        .unwrap();
        assert!(!empty.has_both_buvids());

        let filled = BiliClient::new(HashMap::from([
            ("buvid3".to_string(), "value".to_string()),
            ("buvid4".to_string(), "value".to_string()),
        ]))
        .unwrap();
        assert!(filled.has_both_buvids());
    }

    #[test]
    fn test_clear_auth_keeps_wbi_when_no_session() {
        let client = BiliClient::new(HashMap::new()).unwrap();
        client.set_wbi_keys_sync(WbiKeys {
            img_key: "a".repeat(32),
            sub_key: "b".repeat(32),
            fetched_at: Instant::now(),
        });
        client.clear_auth_cookies_sync();
        assert!(client.wbi_keys.read().unwrap().is_some());

        let client = BiliClient::new(HashMap::from([(
            "SESSDATA".to_string(),
            "token".to_string(),
        )]))
        .unwrap();
        client.set_wbi_keys_sync(WbiKeys {
            img_key: "a".repeat(32),
            sub_key: "b".repeat(32),
            fetched_at: Instant::now(),
        });
        client.clear_auth_cookies_sync();
        assert!(client.wbi_keys.read().unwrap().is_none());
        assert!(!client.export_cookies_sync().contains_key("SESSDATA"));
    }
}
