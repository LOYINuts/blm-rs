//! On-demand release check against GitHub Releases.
//!
//! The player has no telemetry and never polls in the background: this module only fetches the
//! latest published release when the user explicitly asks from the About card.

use anyhow::{Context, Result, bail};
use std::time::Duration;

const LATEST_RELEASE_API: &str = "https://api.github.com/repos/LOYINuts/blm-rs/releases/latest";
const RELEASES_PAGE: &str = "https://github.com/LOYINuts/blm-rs/releases/latest";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseInfo {
    /// Display version without a leading `v` (e.g. `0.3.6`).
    pub version: String,
    /// Release page URL to open in the browser.
    pub url: String,
}

/// Parses a leading `major.minor.patch` from a version/tag, ignoring a leading `v` and any
/// pre-release/build suffix (`-rc.1`, `+meta`).
fn parse_version(raw: &str) -> Option<(u64, u64, u64)> {
    let trimmed = raw.trim();
    // Accept a single optional `v`/`V` prefix only.
    let trimmed = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    let core = trimmed.split(['-', '+']).next().unwrap_or(trimmed);
    let mut parts = core.split('.');
    let major = parts.next()?.trim().parse().ok()?;
    let minor = parts.next().unwrap_or("0").trim().parse().ok()?;
    let patch = parts.next().unwrap_or("0").trim().parse().ok()?;
    Some((major, minor, patch))
}

/// Returns whether `latest` is a strictly newer semver than `current`.
#[must_use]
pub fn is_newer(current: &str, latest: &str) -> bool {
    match (parse_version(current), parse_version(latest)) {
        (Some(cur), Some(new)) => new > cur,
        _ => false,
    }
}

/// Fetches the latest release and returns it only when it is newer than `current`.
pub async fn fetch_latest_release(current: &str) -> Result<Option<ReleaseInfo>> {
    let http = reqwest::Client::builder()
        .user_agent(concat!("blm-rs/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(12))
        .build()
        .context("build update client")?;
    let resp = http
        .get(LATEST_RELEASE_API)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .context("request latest release")?;
    if !resp.status().is_success() {
        bail!("HTTP {}", resp.status());
    }
    let json: serde_json::Value = resp.json().await.context("parse latest release")?;
    let tag = json
        .get("tag_name")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or_default();
    if tag.is_empty() {
        bail!("missing tag_name");
    }
    if parse_version(tag).is_none() {
        // A non-semver tag must not be silently reported as "up to date".
        bail!("unrecognized release tag: {tag}");
    }
    if !is_newer(current, tag) {
        return Ok(None);
    }
    let url = json
        .get("html_url")
        .and_then(|v| v.as_str())
        .filter(|u| u.starts_with("https://"))
        .unwrap_or(RELEASES_PAGE)
        .to_string();
    Ok(Some(ReleaseInfo {
        version: tag.trim_start_matches(['v', 'V']).to_string(),
        url,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_versions_with_prefix_and_suffix() {
        assert_eq!(parse_version("v0.3.5"), Some((0, 3, 5)));
        assert_eq!(parse_version("1.2"), Some((1, 2, 0)));
        assert_eq!(parse_version("2.0.0-rc.1"), Some((2, 0, 0)));
        assert_eq!(parse_version("bad"), None);
        // Only a single `v` prefix is accepted.
        assert_eq!(parse_version("vv1.2.3"), None);
    }

    #[test]
    fn newer_comparison() {
        assert!(is_newer("0.3.5", "v0.3.6"));
        assert!(is_newer("0.3.5", "0.4.0"));
        assert!(is_newer("0.3.5", "1.0.0"));
        assert!(!is_newer("0.3.5", "0.3.5"));
        assert!(!is_newer("0.3.5", "0.3.4"));
        assert!(!is_newer("0.3.5", "not-a-version"));
    }
}
