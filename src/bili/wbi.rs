//! Bilibili WBI request signing: key extraction, mixin-key derivation, and query signing.

use std::time::{SystemTime, UNIX_EPOCH};

const MIXIN_KEY_ENC_TAB: [usize; 64] = [
    46, 47, 18, 2, 53, 8, 23, 32, 15, 50, 10, 31, 58, 3, 45, 35, 27, 43, 5, 49, 33, 9, 42, 19, 29,
    28, 14, 39, 12, 38, 41, 13, 37, 48, 7, 16, 24, 55, 40, 61, 26, 17, 0, 1, 60, 51, 30, 4, 22, 25,
    54, 21, 56, 59, 6, 63, 57, 62, 11, 36, 20, 34, 44, 52,
];

#[must_use]
pub fn extract_key_from_url(url: &str) -> String {
    let filename = url.rsplit('/').next().unwrap_or(url);
    filename.split('.').next().unwrap_or(filename).to_string()
}

#[must_use]
pub fn mixin_key(img_key: &str, sub_key: &str) -> String {
    let orig: Vec<char> = format!("{img_key}{sub_key}").chars().collect();
    MIXIN_KEY_ENC_TAB
        .iter()
        .filter_map(|&idx| orig.get(idx).copied())
        .take(32)
        .collect()
}

fn form_urlencode(input: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(input.len());
    for b in input.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'*' | b'-' | b'.' | b'_' => {
                out.push(b as char);
            }
            b' ' => out.push('+'),
            _ => {
                out.push('%');
                out.push(HEX[(b >> 4) as usize] as char);
                out.push(HEX[(b & 0x0f) as usize] as char);
            }
        }
    }
    out
}

#[must_use]
pub fn sign_wbi_params(
    mut params: Vec<(String, String)>,
    img_key: &str,
    sub_key: &str,
    wts_override: Option<u64>,
) -> Vec<(String, String)> {
    let mixin_key = mixin_key(img_key, sub_key);
    let wts = wts_override.unwrap_or_else(|| {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    });

    params.push(("wts".to_string(), wts.to_string()));
    params.sort_by(|a, b| a.0.cmp(&b.0));

    // Filter WBI-disallowed chars in place so signed and transmitted query parameters match
    // identically.
    for (_, v) in &mut params {
        if v.contains(['!', '\'', '(', ')', '*']) {
            v.retain(|c| !matches!(c, '!' | '\'' | '(' | ')' | '*'));
        }
    }

    let query: String = params
        .iter()
        .map(|(k, v)| format!("{}={}", form_urlencode(k), form_urlencode(v)))
        .collect::<Vec<_>>()
        .join("&");

    let w_rid = format!("{:x}", md5::compute(format!("{query}{mixin_key}")));
    params.push(("w_rid".to_string(), w_rid));
    params
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_extract_key_and_mixin_key() {
        let img = extract_key_from_url(
            "https://i0.hdslb.com/bfs/wbi/7cd084941338484aae1ad9425b84077c.png",
        );
        let sub = extract_key_from_url(
            "https://i0.hdslb.com/bfs/wbi/4932caff0ff746eab6f01bf08b70ac45.png",
        );
        assert_eq!(img, "7cd084941338484aae1ad9425b84077c");
        assert_eq!(sub, "4932caff0ff746eab6f01bf08b70ac45");
        let mixin = mixin_key(&img, &sub);
        assert_eq!(mixin, "ea1db124af3c7062474693fa704f4ff8");
    }

    #[test]
    fn test_wbi_signing_deterministic() {
        let params = vec![
            ("foo".to_string(), "114".to_string()),
            ("bar".to_string(), "514".to_string()),
            ("baz".to_string(), "1919810".to_string()),
        ];
        let signed = sign_wbi_params(
            params,
            "7cd084941338484aae1ad9425b84077c",
            "4932caff0ff746eab6f01bf08b70ac45",
            Some(1702204169),
        );
        let w_rid = signed.iter().find(|(k, _)| k == "w_rid").unwrap().1.clone();
        assert_eq!(w_rid.len(), 32);

        // WBI-disallowed chars (`!'()*`) are stripped from emitted params too so hash & query match
        let filtered = sign_wbi_params(
            vec![("keyword".to_string(), "hello!(world)*'".to_string())],
            "7cd084941338484aae1ad9425b84077c",
            "4932caff0ff746eab6f01bf08b70ac45",
            Some(1702204169),
        );
        assert_eq!(
            filtered
                .iter()
                .find(|(k, _)| k == "keyword")
                .map(|(_, v)| v.as_str()),
            Some("helloworld")
        );

        // Query encoding must match application/x-www-form-urlencoded used by the HTTP client.
        assert_eq!(
            form_urlencode("周杰伦 晴天"),
            "%E5%91%A8%E6%9D%B0%E4%BC%A6+%E6%99%B4%E5%A4%A9"
        );
        assert_eq!(form_urlencode("a~b*c-d.e_f"), "a%7Eb*c-d.e_f");
        let signed_space = sign_wbi_params(
            vec![("keyword".to_string(), "a b~c".to_string())],
            "7cd084941338484aae1ad9425b84077c",
            "4932caff0ff746eab6f01bf08b70ac45",
            Some(1702204169),
        );
        let expected = format!(
            "{:x}",
            md5::compute(format!(
                "keyword=a+b%7Ec&wts=1702204169{}",
                mixin_key(
                    "7cd084941338484aae1ad9425b84077c",
                    "4932caff0ff746eab6f01bf08b70ac45"
                )
            ))
        );
        assert_eq!(
            signed_space
                .iter()
                .find(|(k, _)| k == "w_rid")
                .map(|(_, v)| v.as_str()),
            Some(expected.as_str())
        );
    }
}
