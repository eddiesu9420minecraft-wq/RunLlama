//! Checks GitHub Releases for a newer RunLlama. Nothing is downloaded or
//! installed here: the caller only tells the user what is available.

use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;

/// `owner/name` of the official repository. `RUNLLAMA_UPDATE_REPO` overrides it (tests, forks).
pub const REPO: &str = "eddiesu9420minecraft-wq/RunLlama";

pub fn repo() -> String {
    std::env::var("RUNLLAMA_UPDATE_REPO").ok().filter(|r| crate::hub::valid_repo(r)).unwrap_or_else(|| REPO.to_string())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReleaseInfo {
    pub tag: String,
    pub version: String,
    pub name: String,
    pub prerelease: bool,
    pub published_at: Option<String>,
    pub url: String,
    pub assets: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct UpdateCheck {
    pub current: String,
    pub latest: Option<ReleaseInfo>,
    pub update_available: bool,
    pub releases_url: String,
}

/// Compares versions like `0.2.0-alpha`, `v0.3.0`, `1.0.0-beta.2`
/// (semantic versioning precedence; a leading `v` is ignored).
pub fn compare(a: &str, b: &str) -> Ordering {
    fn split(v: &str) -> (Vec<u64>, Option<String>) {
        let v = v.trim().trim_start_matches(['v', 'V']);
        let v = v.split('+').next().unwrap_or(v);
        let (core, pre) = match v.split_once('-') {
            Some((c, p)) => (c, Some(p.to_string())),
            None => (v, None),
        };
        let mut nums: Vec<u64> = core.split('.').map(|x| x.parse().unwrap_or(0)).collect();
        nums.resize(3, 0);
        (nums, pre)
    }
    let (an, ap) = split(a);
    let (bn, bp) = split(b);
    match an.cmp(&bn) {
        Ordering::Equal => {}
        o => return o,
    }
    match (ap, bp) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(x), Some(y)) => {
            let xs: Vec<&str> = x.split('.').collect();
            let ys: Vec<&str> = y.split('.').collect();
            for (p, q) in xs.iter().zip(ys.iter()) {
                let o = match (p.parse::<u64>(), q.parse::<u64>()) {
                    (Ok(m), Ok(n)) => m.cmp(&n),
                    (Ok(_), Err(_)) => Ordering::Less,
                    (Err(_), Ok(_)) => Ordering::Greater,
                    _ => p.cmp(q),
                };
                if o != Ordering::Equal {
                    return o;
                }
            }
            xs.len().cmp(&ys.len())
        }
    }
}

fn release_of(v: &serde_json::Value) -> Option<ReleaseInfo> {
    if v.get("draft").and_then(|d| d.as_bool()).unwrap_or(false) {
        return None;
    }
    let tag = v.get("tag_name")?.as_str()?.to_string();
    Some(ReleaseInfo {
        version: tag.trim_start_matches(['v', 'V']).to_string(),
        name: v.get("name").and_then(|x| x.as_str()).unwrap_or(&tag).to_string(),
        prerelease: v.get("prerelease").and_then(|x| x.as_bool()).unwrap_or(false),
        published_at: v.get("published_at").and_then(|x| x.as_str()).map(str::to_string),
        url: v.get("html_url").and_then(|x| x.as_str()).unwrap_or_default().to_string(),
        assets: v
            .get("assets")
            .and_then(|a| a.as_array())
            .map(|a| a.iter().filter_map(|x| x.get("name").and_then(|n| n.as_str()).map(str::to_string)).collect())
            .unwrap_or_default(),
        tag,
    })
}

/// The newest published release in a GitHub `releases` API response.
pub fn newest(releases: &serde_json::Value, include_prerelease: bool) -> Option<ReleaseInfo> {
    releases
        .as_array()?
        .iter()
        .filter_map(release_of)
        .filter(|r| include_prerelease || !r.prerelease)
        .max_by(|a, b| compare(&a.version, &b.version))
}

/// Asks GitHub for the newest release. While RunLlama is itself a
/// pre-release, pre-releases count as updates too.
pub async fn check(http: &reqwest::Client, include_prerelease: bool) -> Result<UpdateCheck> {
    let repo = repo();
    let resp = http
        .get(format!("https://api.github.com/repos/{repo}/releases?per_page=20"))
        .header("User-Agent", concat!("RunLlama/", env!("CARGO_PKG_VERSION")))
        .header("Accept", "application/vnd.github+json")
        .timeout(std::time::Duration::from_secs(15))
        .send()
        .await?;
    let status = resp.status();
    if !status.is_success() {
        return Err(Error::Backend(format!("GitHub returned {status}")));
    }
    let v: serde_json::Value = resp.json().await?;
    let latest = newest(&v, include_prerelease);
    let current = crate::VERSION.to_string();
    Ok(UpdateCheck {
        update_available: latest.as_ref().map(|l| compare(&l.version, &current) == Ordering::Greater).unwrap_or(false),
        latest,
        current,
        releases_url: format!("https://github.com/{repo}/releases"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_precedence() {
        assert_eq!(compare("0.2.0-alpha", "0.2.0-alpha"), Ordering::Equal);
        assert_eq!(compare("v0.3.0-alpha", "0.2.0-alpha"), Ordering::Greater);
        assert_eq!(compare("0.2.0", "0.2.0-alpha"), Ordering::Greater);
        assert_eq!(compare("0.2.0-beta", "0.2.0-alpha"), Ordering::Greater);
        assert_eq!(compare("0.2.0-alpha.2", "0.2.0-alpha.10"), Ordering::Less);
        assert_eq!(compare("0.2.0-alpha", "0.2.0-alpha.1"), Ordering::Less);
        assert_eq!(compare("1.0", "0.9.9"), Ordering::Greater);
    }

    #[test]
    fn picks_newest_published_release() {
        let v = serde_json::json!([
            {"tag_name": "v0.2.0-alpha", "prerelease": true, "draft": false, "html_url": "u1", "assets": [{"name": "a.exe"}]},
            {"tag_name": "v0.4.0", "prerelease": false, "draft": true},
            {"tag_name": "v0.3.0-alpha", "prerelease": true, "draft": false},
            {"tag_name": "v0.2.5", "prerelease": false, "draft": false}
        ]);
        assert_eq!(newest(&v, true).unwrap().tag, "v0.3.0-alpha");
        assert_eq!(newest(&v, false).unwrap().tag, "v0.2.5");
        assert!(newest(&serde_json::json!([]), true).is_none());
    }
}
