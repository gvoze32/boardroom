//! Update checker: compares this build with the latest GitHub release.

use std::time::Duration;

use serde::Deserialize;

use crate::Error;

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
const REPOSITORY: &str = env!("CARGO_PKG_REPOSITORY");

/// Release asset name fragment for this platform (matches the release workflow).
pub const PLATFORM: &str = if cfg!(target_os = "windows") {
    "windows"
} else if cfg!(target_os = "macos") {
    "macos"
} else {
    "linux"
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    pub tag: String,
    pub page_url: String,
    /// Download for this platform, if the release has one.
    pub asset_url: Option<String>,
}

#[derive(Deserialize)]
struct GitHubRelease {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<GitHubAsset>,
}

#[derive(Deserialize)]
struct GitHubAsset {
    name: String,
    browser_download_url: String,
}

/// `v1.2.3`, `1.2.3-beta` -> (1, 2, 3).
pub fn parse_version(text: &str) -> Option<(u64, u64, u64)> {
    let core = text.trim().trim_start_matches(['v', 'V']).split(['-', '+']).next()?;
    let mut parts = core.split('.').map(|p| p.parse::<u64>().ok());
    let version = (parts.next()??, parts.next().unwrap_or(Some(0))?, parts.next().unwrap_or(Some(0))?);
    parts.next().is_none().then_some(version)
}

/// Whether `tag` parses as a version newer than `current`.
fn is_newer(tag: &str, current: &str) -> bool {
    matches!((parse_version(tag), parse_version(current)), (Some(latest), Some(mine)) if latest > mine)
}

/// Parse the GitHub "latest release" JSON; `Some` only when it is newer than `current`.
pub fn newer_release(json: &str, current: &str, platform: &str) -> Result<Option<Release>, Error> {
    let release: GitHubRelease =
        serde_json::from_str(json).map_err(|e| Error::new(format!("Unexpected reply from GitHub ({e}).")))?;
    if release.draft || release.prerelease || !is_newer(&release.tag_name, current) {
        return Ok(None);
    }
    let asset_url = release
        .assets
        .iter()
        .find(|a| a.name.to_lowercase().contains(platform))
        .map(|a| a.browser_download_url.clone());
    Ok(Some(Release { tag: release.tag_name, page_url: release.html_url, asset_url }))
}

/// The tag in the `Location` of `github.com/{slug}/releases/latest`
/// (`https://github.com/o/r/releases/tag/v1.2.3` -> `v1.2.3`).
pub fn tag_from_location(location: &str) -> Option<&str> {
    let (_, rest) = location.split_once("/releases/tag/")?;
    let tag = rest.split(['?', '#', '/']).next()?;
    (!tag.is_empty()).then_some(tag)
}

/// The release workflow's file name for this platform's download, if it builds one
/// (`$APP-v$version-windows-x64.exe`, with `APP: Boardroom`).
pub fn asset_name(tag: &str, platform: &str) -> Option<String> {
    (platform == "windows").then(|| format!("Boardroom-{tag}-windows-x64.exe"))
}

/// `owner/repo` from the crate's `repository` URL.
pub fn repository_slug() -> Option<String> {
    let rest = REPOSITORY.trim_end_matches('/').trim_end_matches(".git");
    let rest = rest.strip_prefix("https://github.com/")?;
    (rest.split('/').count() == 2).then(|| rest.to_string())
}

const USER_AGENT: &str = concat!("boardroom/", env!("CARGO_PKG_VERSION"));

fn agent(max_redirects: u32) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(10)))
        .max_redirects(max_redirects)
        .build()
        .into()
}

/// Ask GitHub for the latest release (blocking; run off the UI thread).
///
/// Uses the API first. Without a login the API allows 60 calls an hour per IP, shared by
/// everything on the network, so when it refuses (403/429) or fails on GitHub's side, the
/// release page's redirect is read instead; the website isn't under that limit.
pub fn check() -> Result<Option<Release>, Error> {
    let slug = repository_slug().ok_or_else(|| Error::new("The GitHub repository isn't set in Cargo.toml."))?;
    match fetch_api(&slug) {
        Ok(body) => newer_release(&body, CURRENT_VERSION, PLATFORM),
        Err(ureq::Error::StatusCode(code)) => check_website(&slug, CURRENT_VERSION).ok_or_else(|| refused(code)),
        Err(e) => Err(Error::new(format!("Couldn't check for updates ({e})."))),
    }
}

fn fetch_api(slug: &str) -> Result<String, ureq::Error> {
    agent(10)
        .get(format!("https://api.github.com/repos/{slug}/releases/latest"))
        .header("User-Agent", USER_AGENT)
        .header("Accept", "application/vnd.github+json")
        .call()?
        .body_mut()
        .read_to_string()
}

/// `github.com/{slug}/releases/latest` redirects to the latest release's tag page (drafts and
/// prereleases are skipped, as with the API). `None` when that doesn't work as expected.
fn check_website(slug: &str, current: &str) -> Option<Option<Release>> {
    let agent = agent(0);
    let response = agent
        .get(format!("https://github.com/{slug}/releases/latest"))
        .header("User-Agent", USER_AGENT)
        .call()
        .ok()?;
    let location = response.headers().get("location")?.to_str().ok()?;
    let tag = tag_from_location(location)?;
    if !is_newer(tag, current) {
        return Some(None);
    }
    // The website doesn't list the assets, so build the expected download link and keep it
    // only if GitHub has that file (it answers a redirect to the file, or 404).
    let asset_url = asset_name(tag, PLATFORM)
        .map(|name| format!("https://github.com/{slug}/releases/download/{tag}/{name}"))
        .filter(|url| agent.head(url).header("User-Agent", USER_AGENT).call().is_ok());
    Some(Some(Release {
        tag: tag.to_string(),
        page_url: format!("https://github.com/{slug}/releases/tag/{tag}"),
        asset_url,
    }))
}

fn refused(code: u16) -> Error {
    match code {
        403 | 429 => Error::new("GitHub is limiting update checks from this network right now. Try again in an hour."),
        _ => Error::new(format!("Couldn't check for updates (GitHub replied {code}).")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const JSON: &str = r#"{"tag_name":"v0.3.0","html_url":"https://github.com/o/r/releases/tag/v0.3.0",
        "draft":false,"prerelease":false,"assets":[
        {"name":"Boardroom-linux-x64.tar.gz","browser_download_url":"https://x/linux"},
        {"name":"Boardroom-windows-x64.zip","browser_download_url":"https://x/windows"}]}"#;

    #[test]
    fn newer_tag_offers_platform_asset() {
        let r = newer_release(JSON, "0.2.9", "windows").unwrap().unwrap();
        assert_eq!(r.tag, "v0.3.0");
        assert_eq!(r.asset_url.as_deref(), Some("https://x/windows"));
        assert_eq!(newer_release(JSON, "0.2.9", "macos").unwrap().unwrap().asset_url, None);
    }

    #[test]
    fn same_or_older_tag_is_not_an_update() {
        assert_eq!(newer_release(JSON, "0.3.0", "windows").unwrap(), None);
        assert_eq!(newer_release(JSON, "0.10.0", "windows").unwrap(), None);
    }

    #[test]
    fn version_parsing_is_numeric() {
        assert_eq!(parse_version("v0.10.2"), Some((0, 10, 2)));
        assert_eq!(parse_version("1.2.3-beta.1"), Some((1, 2, 3)));
        assert!(parse_version("0.10.0") > parse_version("0.9.9"));
        assert_eq!(parse_version("latest"), None);
    }

    #[test]
    fn tag_is_read_from_the_release_redirect() {
        assert_eq!(tag_from_location("https://github.com/o/r/releases/tag/v0.4.2"), Some("v0.4.2"));
        assert_eq!(tag_from_location("/o/r/releases/tag/v1.0.0?x=1"), Some("v1.0.0"));
        // No releases yet: GitHub sends you to the release list instead.
        assert_eq!(tag_from_location("https://github.com/o/r/releases"), None);
        assert_eq!(tag_from_location("https://github.com/o/r/releases/tag/"), None);
    }

    #[test]
    fn asset_name_matches_the_release_workflow() {
        assert_eq!(asset_name("v0.4.2", "windows").as_deref(), Some("Boardroom-v0.4.2-windows-x64.exe"));
        assert_eq!(asset_name("v0.4.2", "macos"), None);
    }
}
