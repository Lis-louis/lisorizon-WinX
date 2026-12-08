//! 新しい版が出たかを確かめる。GitHub の「最新のリリース」を読むだけで、自動では入れ替えない

use serde_json::Value;
use std::time::Duration;

pub const REPOSITORY: &str = "Lis-louis/lisorizon-WinX";
/// 自動で確かめる間隔（秒）
pub const INTERVAL: u64 = 24 * 3600;

pub fn pages() -> String {
    format!("https://github.com/{REPOSITORY}/releases/")
}

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct Release {
    pub version: String,
    /// リリースのページ（GitHub）
    pub url: String,
    pub name: String,
}

/// "v0.5.0" や "0.5.0-beta" を [0, 5, 0] にする
pub fn numbers(s: &str) -> Option<Vec<u64>> {
    let t = s.trim();
    let t = t.strip_prefix(['v', 'V']).unwrap_or(t);
    let t = t.split(['-', '+']).next().unwrap_or("");
    let parts: Vec<Option<u64>> = t.split('.').map(|p| p.parse().ok()).collect();
    if parts.is_empty() || parts.len() > 4 || parts.iter().any(Option::is_none) {
        return None;
    }
    Some(parts.into_iter().flatten().collect())
}

/// a が b より新しいか（0.5 と 0.5.0 は同じ）
pub fn is_newer(a: &str, than: &str) -> bool {
    let (Some(mut x), Some(mut y)) = (numbers(a), numbers(than)) else { return false };
    let n = x.len().max(y.len());
    x.resize(n, 0);
    y.resize(n, 0);
    x > y
}

/// GitHub の答えから読む。下書き・試しの版・このリポジトリ以外のページは使わない
pub fn parse(data: &[u8]) -> Option<Release> {
    let o: Value = serde_json::from_slice(data).ok()?;
    let tag = o["tag_name"].as_str()?;
    numbers(tag)?;
    let page = o["html_url"].as_str()?;
    if !page.starts_with(&pages()) || o["draft"] == Value::Bool(true) || o["prerelease"] == Value::Bool(true) {
        return None;
    }
    let v = tag.strip_prefix(['v', 'V']).unwrap_or(tag).to_string();
    let name = o["name"].as_str().filter(|n| !n.is_empty()).map(String::from).unwrap_or_else(|| format!("lisorizon-winX {v}"));
    Some(Release { version: v, url: page.into(), name })
}

/// 最新の版を読む。送るのはアプリの名前と版だけ
pub async fn latest(current: &str) -> anyhow::Result<Option<Release>> {
    let c = reqwest::Client::builder().timeout(Duration::from_secs(15)).user_agent(format!("lisorizon-winX/{current}")).build()?;
    let r = c.get(format!("https://api.github.com/repos/{REPOSITORY}/releases/latest")).header("Accept", "application/vnd.github+json").send().await?;
    // まだリリースがない（404）ときは「新しい版はない」
    if r.status().as_u16() == 404 {
        return Ok(None);
    }
    if !r.status().is_success() {
        anyhow::bail!("GitHub answered {}", r.status());
    }
    Ok(parse(&r.bytes().await?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert_eq!(numbers("v0.5.0-beta"), Some(vec![0, 5, 0]));
        assert!(numbers("x1").is_none());
        assert!(is_newer("0.5.1", "0.5"));
        assert!(!is_newer("0.5", "0.5.0"));
        assert!(!is_newer("0.4.9", "0.5"));
    }

    #[test]
    fn reads_releases() {
        let ok = format!(r#"{{"tag_name":"v1.2.0","html_url":"{}tag/v1.2.0","name":""}}"#, pages());
        assert_eq!(parse(ok.as_bytes()).unwrap().version, "1.2.0");
        let other = r#"{"tag_name":"v1.2.0","html_url":"https://evil.example/x"}"#;
        assert!(parse(other.as_bytes()).is_none());
        let pre = format!(r#"{{"tag_name":"v1.2.0","html_url":"{}tag/v1.2.0","prerelease":true}}"#, pages());
        assert!(parse(pre.as_bytes()).is_none());
    }
}
