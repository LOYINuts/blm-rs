//! Bilibili authentication helpers: QR login, cookie parsing, and credential verification.

use anyhow::{Result, bail};
use cpui::t;
use qrcode::{Color, QrCode};
use std::collections::HashMap;

use crate::bili::{BiliClient, WbiKeys, collect_set_cookies};
use crate::models::BiliUser;

#[derive(Debug, Clone)]
pub struct QrSession {
    pub qrcode_key: String,
    pub png_bytes: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QrPollStatus {
    WaitingScan,
    ScannedWaitingConfirm,
    Expired,
    Success,
}

impl BiliClient {
    pub async fn generate_login_qr(&self) -> Result<QrSession> {
        let resp = self
            .http()
            .get("https://passport.bilibili.com/x/passport-login/web/qrcode/generate")
            .send()
            .await
            .map_err(|err| {
                let detail = err.to_string();
                anyhow::anyhow!("{}", t!("err-bili-qr-request", err = detail.as_str()))
            })?;
        if !resp.status().is_success() {
            let status = resp.status().to_string();
            bail!("{}", t!("err-bili-qr-http", status = status.as_str()));
        }

        let json: serde_json::Value = resp.json().await.map_err(|err| {
            let detail = err.to_string();
            anyhow::anyhow!("{}", t!("err-bili-qr-invalid", err = detail.as_str()))
        })?;
        let code = json.get("code").and_then(|v| v.as_i64()).unwrap_or(-1);
        if code != 0 {
            bail!("{}", t!("err-bili-qr-generate", code = code));
        }

        let url = json
            .pointer("/data/url")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow::anyhow!("{}", t!("err-bili-qr-missing-url")))?
            .to_string();
        let qrcode_key = json
            .pointer("/data/qrcode_key")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow::anyhow!("{}", t!("err-bili-qr-missing-key")))?
            .to_string();

        let png_bytes = render_qr_png(&url, 6)?;

        Ok(QrSession {
            qrcode_key,
            png_bytes,
        })
    }

    /// Polls QR login status without mutating shared `BiliClient` cookies; the caller applies any
    /// returned cookies only after verifying the login modal request is still active.
    pub async fn poll_login_qr(
        &self,
        qrcode_key: &str,
    ) -> Result<(QrPollStatus, HashMap<String, String>)> {
        let resp = self
            .http()
            .get("https://passport.bilibili.com/x/passport-login/web/qrcode/poll")
            .query(&[("qrcode_key", qrcode_key)])
            .send()
            .await
            .map_err(|err| {
                let detail = err.to_string();
                anyhow::anyhow!("{}", t!("err-bili-qr-poll-request", err = detail.as_str()))
            })?;

        let set_cookies: HashMap<String, String> = collect_set_cookies(&resp)
            .into_iter()
            .filter_map(|(k, v)| v.map(|val| (k, val)))
            .collect();
        if !resp.status().is_success() {
            let status = resp.status().to_string();
            bail!("{}", t!("err-bili-qr-poll-http", status = status.as_str()));
        }
        let json: serde_json::Value = resp.json().await.map_err(|err| {
            let detail = err.to_string();
            anyhow::anyhow!("{}", t!("err-bili-qr-poll-invalid", err = detail.as_str()))
        })?;
        let status_code = json
            .pointer("/data/code")
            .and_then(|v| v.as_i64())
            .unwrap_or(-1);

        let status = match status_code {
            0 => {
                if !set_cookies
                    .get("SESSDATA")
                    .is_some_and(|v| !v.trim().is_empty())
                {
                    bail!("{}", t!("err-bili-cookie-invalid"));
                }
                QrPollStatus::Success
            }
            86101 => QrPollStatus::WaitingScan,
            86090 => QrPollStatus::ScannedWaitingConfirm,
            86038 => QrPollStatus::Expired,
            other => bail!("{}", t!("err-bili-qr-status", code = other)),
        };
        Ok((status, set_cookies))
    }

    /// Direct login using a pasted `SESSDATA` value or full browser `Cookie` header string.
    /// Does not mutate `BiliClient` cookies; the caller commits them only after verifying
    /// `auth_epoch`.
    pub(crate) async fn verify_cookie_input(
        &self,
        raw: &str,
    ) -> Result<(BiliUser, HashMap<String, String>, Option<WbiKeys>)> {
        let parsed = parse_cookie_input(raw)?;
        match self.verify_nav_cookies(&parsed).await? {
            (Some(user), maybe_keys) => Ok((user, parsed, maybe_keys)),
            (None, _) => bail!("{}", t!("err-bili-cookie-invalid")),
        }
    }
}

/// Cookie names accepted from pasted browser session data.
const ALLOWED_COOKIE_NAMES: [&str; 9] = [
    "SESSDATA",
    "bili_jct",
    "DedeUserID",
    "DedeUserID__ckMd5",
    "buvid3",
    "buvid4",
    "b_nut",
    "b_lsid",
    "_uuid",
];

fn is_allowed_cookie_name(name: &str) -> bool {
    ALLOWED_COOKIE_NAMES.contains(&name)
}

/// Normalizes a pasted SESSDATA value. Browser DevTools usually shows the wire form
/// (`%2C`-encoded), but some browsers/tools display the URL-decoded value containing literal
/// commas (and `=` padding). When decoded commas are present, re-encode `,` and `=` back to
/// their wire form so the outgoing `Cookie` header stays valid; otherwise validate as-is.
fn normalize_sessdata_value(value: &str) -> Result<String> {
    let value = value.trim();
    let value = value
        .strip_prefix('"')
        .and_then(|v| v.strip_suffix('"'))
        .unwrap_or(value);
    if value.is_empty() {
        bail!("{}", t!("err-bili-cookie-invalid"));
    }
    if !value.contains(',') {
        if !super::is_valid_cookie_value(value) {
            bail!("{}", t!("err-bili-cookie-invalid"));
        }
        return Ok(value.to_string());
    }
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            ',' => out.push_str("%2C"),
            '=' => out.push_str("%3D"),
            ch if ch.is_ascii_graphic() && !matches!(ch, '"' | '\\' | ';') => out.push(ch),
            _ => bail!("{}", t!("err-bili-cookie-invalid")),
        }
    }
    Ok(out)
}

fn insert_allowed_cookie(map: &mut HashMap<String, String>, k: &str, v: &str) -> Result<()> {
    let k = k.trim();
    let v = v.trim();
    let v = v
        .strip_prefix('"')
        .and_then(|inner| inner.strip_suffix('"'))
        .unwrap_or(v);
    if !is_allowed_cookie_name(k) || v.is_empty() {
        return Ok(());
    }
    let value = if k == "SESSDATA" {
        normalize_sessdata_value(v)?
    } else {
        if !super::is_valid_cookie_value(v) {
            bail!("{}", t!("err-bili-cookie-invalid"));
        }
        v.to_string()
    };
    map.insert(k.to_string(), value);
    Ok(())
}

fn parse_cookie_pairs(text: &str, map: &mut HashMap<String, String>) -> Result<()> {
    for part in text.split(';') {
        if let Some((k, v)) = part.trim().split_once('=') {
            insert_allowed_cookie(map, k, v)?;
        }
    }
    Ok(())
}

fn enclosing_quote_at(raw: &str, idx: usize) -> Option<char> {
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for ch in raw[..idx].chars() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' && quote.is_some() {
            escaped = true;
            continue;
        }
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) => {}
            None if ch == '\'' || ch == '"' => quote = Some(ch),
            None => {}
        }
    }
    quote
}

fn find_unescaped_quote(text: &str, quote: char) -> Option<usize> {
    let mut escaped = false;
    for (idx, ch) in text.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
            continue;
        }
        if ch == quote {
            return Some(idx);
        }
    }
    None
}

fn is_curl_command(raw: &str) -> bool {
    let command = raw
        .trim_start()
        .strip_prefix("$ ")
        .or_else(|| raw.trim_start().strip_prefix("> "))
        .unwrap_or(raw)
        .trim_start();
    let first = command.split_whitespace().next().unwrap_or_default();
    let lower = first.to_ascii_lowercase();
    lower == "curl" || lower == "curl.exe"
}

fn trim_cmd_quote_tail(segment: &str) -> &str {
    let trimmed = segment.trim_end();
    trimmed.strip_suffix('^').unwrap_or(trimmed).trim_end()
}

fn extract_curl_cookie_segment(raw: &str) -> Option<&str> {
    let lower = raw.to_ascii_lowercase();
    for needle in ["cookie:", "-b ", "--cookie "] {
        let mut search_from = 0usize;
        while let Some(rel) = lower[search_from..].find(needle) {
            let idx = search_from + rel;
            let after_needle = idx + needle.len();
            if needle == "cookie:" {
                // Only accept `Cookie:` as a header name, not as the suffix of `x-cookie:`.
                let boundary = raw[..idx]
                    .chars()
                    .next_back()
                    .is_none_or(|c| c.is_whitespace() || c == '\'' || c == '"' || c == '\\');
                if !boundary {
                    search_from = after_needle;
                    continue;
                }
                let tail = &raw[after_needle..];
                let quote = enclosing_quote_at(raw, idx);
                let end = match quote {
                    Some(q) => find_unescaped_quote(tail, q).unwrap_or(tail.len()),
                    None => tail.find(['\r', '\n', '\\']).unwrap_or(tail.len()),
                };
                let seg = match quote {
                    Some(_) => trim_cmd_quote_tail(&tail[..end]),
                    None => tail[..end].trim(),
                };
                if !seg.is_empty() {
                    return Some(seg);
                }
            } else {
                let boundary = raw[..idx]
                    .chars()
                    .next_back()
                    .is_none_or(char::is_whitespace);
                if !boundary {
                    search_from = after_needle;
                    continue;
                }
                let after = raw[after_needle..].trim_start();
                // Windows cmd escapes quotes as `^"`, so strip a leading caret before looking for
                // the opening quote.
                let after = after.strip_prefix('^').unwrap_or(after);
                if let Some(first) = after.chars().next() {
                    if first == '\'' || first == '"' {
                        if let Some(end) = find_unescaped_quote(&after[1..], first) {
                            return Some(trim_cmd_quote_tail(&after[1..1 + end]));
                        }
                    } else {
                        let end = after
                            .find(|c: char| {
                                c.is_whitespace() || c == '\r' || c == '\n' || c == '\\'
                            })
                            .unwrap_or(after.len());
                        let seg = after[..end].trim();
                        if !seg.is_empty() {
                            return Some(seg);
                        }
                    }
                }
            }
            search_from = after_needle;
        }
    }
    None
}

/// Parses a bare `SESSDATA`, semicolon `Cookie` header, copied `cURL` command, or Cookie JSON
/// export.
pub fn parse_cookie_input(raw: &str) -> Result<HashMap<String, String>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        bail!("{}", t!("status-cookie-empty"));
    }

    let mut map = HashMap::new();
    if (trimmed.starts_with('[') || trimmed.starts_with('{'))
        && let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed)
    {
        match val {
            serde_json::Value::Array(items) => {
                for item in items {
                    if let (Some(k), Some(v)) = (
                        item.get("name").and_then(|x| x.as_str()),
                        item.get("value").and_then(|x| x.as_str()),
                    ) {
                        insert_allowed_cookie(&mut map, k, v)?;
                    }
                }
            }
            serde_json::Value::Object(obj) => {
                for (k, v) in obj {
                    if let Some(vs) = v.as_str() {
                        insert_allowed_cookie(&mut map, &k, vs)?;
                    }
                }
            }
            _ => {}
        }
        if !map.contains_key("SESSDATA") {
            bail!("{}", t!("err-bili-cookie-missing-sessdata"));
        }
        return Ok(map);
    }

    if is_curl_command(trimmed)
        && let Some(cookie_seg) = extract_curl_cookie_segment(trimmed)
    {
        parse_cookie_pairs(cookie_seg, &mut map)?;
        if !map.contains_key("SESSDATA") {
            bail!("{}", t!("err-bili-cookie-missing-sessdata"));
        }
        return Ok(map);
    }

    let body = trimmed
        .get(.."cookie:".len())
        .filter(|prefix| prefix.eq_ignore_ascii_case("cookie:"))
        .map_or(trimmed, |_| &trimmed["cookie:".len()..])
        .trim();

    if body.is_empty() {
        bail!("{}", t!("status-cookie-empty"));
    }
    if body.chars().any(char::is_control) {
        bail!("{}", t!("err-bili-cookie-invalid"));
    }

    // Only treat the body as a cookie list when some entry names a known Bilibili cookie;
    // a URL-decoded bare SESSDATA may itself contain `=` padding or commas.
    let looks_like_cookie_pairs = body.split(';').any(|part| {
        part.trim()
            .split_once('=')
            .is_some_and(|(k, _)| is_allowed_cookie_name(k.trim()))
    });
    if looks_like_cookie_pairs {
        parse_cookie_pairs(body, &mut map)?;
    } else {
        // User pasted bare SESSDATA value directly
        map.insert("SESSDATA".to_string(), normalize_sessdata_value(body)?);
    }

    if !map.contains_key("SESSDATA") {
        bail!("{}", t!("err-bili-cookie-missing-sessdata"));
    }
    Ok(map)
}

pub fn render_qr_png(content: &str, scale: u32) -> Result<Vec<u8>> {
    let code = QrCode::new(content.as_bytes()).map_err(|err| {
        let detail = err.to_string();
        anyhow::anyhow!("{}", t!("err-bili-qr-render", err = detail.as_str()))
    })?;
    let width = code.width() as u32;
    let quiet = 4u32;
    let total = (width + quiet * 2) * scale;

    let mut img = image::RgbaImage::from_pixel(total, total, image::Rgba([255, 255, 255, 255]));
    for y in 0..width {
        for x in 0..width {
            if code[(x as usize, y as usize)] == Color::Dark {
                let px0 = (x + quiet) * scale;
                let py0 = (y + quiet) * scale;
                for dy in 0..scale {
                    for dx in 0..scale {
                        img.put_pixel(px0 + dx, py0 + dy, image::Rgba([18, 18, 22, 255]));
                    }
                }
            }
        }
    }

    let mut buf = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(img)
        .write_to(&mut buf, image::ImageFormat::Png)
        .map_err(|err| {
            let detail = err.to_string();
            anyhow::anyhow!("{}", t!("err-bili-qr-render", err = detail.as_str()))
        })?;
    Ok(buf.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_cookie_input_bare_and_full() {
        let bare = parse_cookie_input("abc123%2C456").expect("bare sessdata");
        assert_eq!(
            bare.get("SESSDATA").map(String::as_str),
            Some("abc123%2C456")
        );

        // URL-decoded SESSDATA (literal commas / `=` padding) pasted bare must be re-encoded.
        let decoded_bare = parse_cookie_input("abc123,456,def==").expect("decoded bare sessdata");
        assert_eq!(
            decoded_bare.get("SESSDATA").map(String::as_str),
            Some("abc123%2C456%2Cdef%3D%3D")
        );
        let quoted_bare = parse_cookie_input("\"abc123%2C456\"").expect("quoted sessdata");
        assert_eq!(
            quoted_bare.get("SESSDATA").map(String::as_str),
            Some("abc123%2C456")
        );
        let decoded_full = parse_cookie_input("SESSDATA=abc,def==; bili_jct=csrf; DedeUserID=42")
            .expect("decoded header");
        assert_eq!(
            decoded_full.get("SESSDATA").map(String::as_str),
            Some("abc%2Cdef%3D%3D")
        );
        assert_eq!(
            decoded_full.get("bili_jct").map(String::as_str),
            Some("csrf")
        );
        assert!(parse_cookie_input("abc def").is_err());

        let full = parse_cookie_input(
            "Cookie: buvid3=xyz; SESSDATA=tok123; bili_jct=csrf999; DedeUserID=42; other=ignored",
        )
        .expect("full header");
        assert_eq!(full.get("SESSDATA").map(String::as_str), Some("tok123"));
        assert_eq!(full.get("bili_jct").map(String::as_str), Some("csrf999"));
        assert_eq!(full.get("DedeUserID").map(String::as_str), Some("42"));
        assert!(!full.contains_key("other"));

        assert!(parse_cookie_input("foo=bar; baz=1").is_err());
        assert!(parse_cookie_input("SESSDATA=abc\r\nX-Injected: 1").is_err());
        assert!(parse_cookie_input("SESSDATA=abc\0").is_err());

        let curl_cmd = concat!(
            "curl 'https://api.bilibili.com/x/web-interface/nav' \\\n",
            "  -H 'cookie: buvid3=b3; SESSDATA=curl_tok; bili_jct=curl_csrf'\n"
        );
        let from_curl = parse_cookie_input(curl_cmd).expect("curl paste");
        assert_eq!(
            from_curl.get("SESSDATA").map(String::as_str),
            Some("curl_tok")
        );
        assert_eq!(
            from_curl.get("bili_jct").map(String::as_str),
            Some("curl_csrf")
        );

        // Unquoted -b cookie value and quoted header containing apostrophes.
        let curl_unquoted =
            "curl https://api.bilibili.com/x -b SESSDATA=curl_tok2;bili_jct=csrf2 --data 'x=1'";
        let from_unquoted = parse_cookie_input(curl_unquoted).expect("unquoted curl -b");
        assert_eq!(
            from_unquoted.get("SESSDATA").map(String::as_str),
            Some("curl_tok2")
        );
        let curl_quoted = concat!(
            "curl 'https://api.bilibili.com/x' ",
            "-H \"cookie: SESSDATA=tok3; bili_jct=c3\" -d 'a'\"'\"'b'"
        );
        let from_quoted = parse_cookie_input(curl_quoted).expect("quoted curl header");
        assert_eq!(
            from_quoted.get("SESSDATA").map(String::as_str),
            Some("tok3")
        );
        assert_eq!(from_quoted.get("bili_jct").map(String::as_str), Some("c3"));
        let curl_escaped_quote = concat!(
            r#"curl 'https://api.bilibili.com/x' -H "cookie: other=\"q\"; "#,
            r#"SESSDATA=tok4" -d 'a'"#
        );
        let from_escaped_quote =
            parse_cookie_input(curl_escaped_quote).expect("escaped quote in curl header");
        assert_eq!(
            from_escaped_quote.get("SESSDATA").map(String::as_str),
            Some("tok4")
        );
        let curl_escaped_b = r#"curl https://api.bilibili.com/x -b "other=\"q\"; SESSDATA=tok5""#;
        let from_escaped_b = parse_cookie_input(curl_escaped_b).expect("escaped quote in curl -b");
        assert_eq!(
            from_escaped_b.get("SESSDATA").map(String::as_str),
            Some("tok5")
        );
        // `curl.exe` / shell prompt variants and unrelated `x-cookie:` headers.
        let curl_exe = concat!(
            "curl.exe 'https://api.bilibili.com/x' ",
            "-H 'x-cookie: ignored=1' -H 'Cookie: SESSDATA=tok6; b_nut=123'\n"
        );
        let from_curl_exe = parse_cookie_input(curl_exe).expect("curl.exe paste");
        assert_eq!(
            from_curl_exe.get("SESSDATA").map(String::as_str),
            Some("tok6")
        );
        assert_eq!(from_curl_exe.get("b_nut").map(String::as_str), Some("123"));
        let prompt_curl = concat!(
            "$ curl 'https://api.bilibili.com/x' ",
            "-H 'Cookie: SESSDATA=tok7'\n"
        );
        let from_prompt = parse_cookie_input(prompt_curl).expect("prompt curl paste");
        assert_eq!(
            from_prompt.get("SESSDATA").map(String::as_str),
            Some("tok7")
        );

        // Windows cmd "Copy as cURL" uses caret-escaped quotes and caret line continuations.
        let cmd_curl = concat!(
            "curl ^\"https://api.bilibili.com/x/web-interface/nav^\" ^\n",
            "  -H ^\"cookie: buvid3=cmd_b3; SESSDATA=cmd_tok; bili_jct=cmd_csrf^\" ^\n",
            "  --compressed"
        );
        let from_cmd = parse_cookie_input(cmd_curl).expect("cmd curl paste");
        assert_eq!(
            from_cmd.get("SESSDATA").map(String::as_str),
            Some("cmd_tok")
        );
        assert_eq!(
            from_cmd.get("bili_jct").map(String::as_str),
            Some("cmd_csrf")
        );
        assert_eq!(from_cmd.get("buvid3").map(String::as_str), Some("cmd_b3"));

        let cmd_b_curl = concat!(
            "curl ^\"https://api.bilibili.com/x^\" ",
            "-b ^\"SESSDATA=cmdb_tok; bili_jct=cmdb_csrf^\""
        );
        let from_cmd_b = parse_cookie_input(cmd_b_curl).expect("cmd curl -b paste");
        assert_eq!(
            from_cmd_b.get("SESSDATA").map(String::as_str),
            Some("cmdb_tok")
        );
        assert_eq!(
            from_cmd_b.get("bili_jct").map(String::as_str),
            Some("cmdb_csrf")
        );

        let json_export =
            r#"[{"name":"SESSDATA","value":"json_tok"},{"name":"DedeUserID","value":"99"}]"#;
        let from_json = parse_cookie_input(json_export).expect("json paste");
        assert_eq!(
            from_json.get("SESSDATA").map(String::as_str),
            Some("json_tok")
        );
        assert_eq!(from_json.get("DedeUserID").map(String::as_str), Some("99"));
    }
}
