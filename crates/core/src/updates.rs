//! 新しい版が出たかを確かめる（GitHub の「最新のリリース」を読む）。
//! インストーラーがあれば取ってきて、GitHub が示す SHA-256 と合うものだけを使う

use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const REPOSITORY: &str = "Lis-louis/lisorizon-WinX";
/// 自動で確かめる間隔（秒）
pub const INTERVAL: u64 = 24 * 3600;

pub fn pages() -> String {
    format!("https://github.com/{REPOSITORY}/releases/")
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Release {
    pub version: String,
    /// リリースのページ（GitHub）
    pub url: String,
    pub name: String,
    /// Windows のインストーラー（無いリリースもある）
    pub installer: Option<Installer>,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Installer {
    pub name: String,
    pub url: String,
    pub size: u64,
    /// GitHub が計った SHA-256（16 進の小文字）
    pub sha256: String,
}

/// インストーラーの名前：lisorizon-winX_1.2.0_x64-setup.exe
fn installer(o: &Value) -> Option<Installer> {
    let assets = o["assets"].as_array()?;
    let prefix = format!("https://github.com/{REPOSITORY}/releases/download/");
    assets.iter().find_map(|a| {
        let name = a["name"].as_str()?;
        let url = a["browser_download_url"].as_str()?;
        let sha = a["digest"].as_str()?.strip_prefix("sha256:")?.to_lowercase();
        let ok = name.starts_with("lisorizon-winX_")
            && name.ends_with("_x64-setup.exe")
            && !name.contains(['/', '\\'])
            && url.starts_with(&prefix)
            && sha.len() == 64
            && sha.chars().all(|c| c.is_ascii_hexdigit());
        ok.then(|| Installer { name: name.into(), url: url.into(), size: a["size"].as_u64().unwrap_or(0), sha256: sha })
    })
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
    Some(Release { version: v, url: page.into(), name, installer: installer(&o) })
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

/// 前に取ってきたインストーラーがそのまま残っていれば、その場所（SHA-256 が合うものだけ）
pub fn downloaded(i: &Installer, dir: &Path) -> Option<PathBuf> {
    if i.name.contains(['/', '\\']) {
        return None;
    }
    let p = dir.join(&i.name);
    (p.is_file() && sha256_file(&p).ok()? == i.sha256).then_some(p)
}

/// インストーラーを `dir` に取ってくる。SHA-256 が合わなければ消して失敗にする。
/// 前に取って合っているものがあれば、それを使う
pub async fn download(i: &Installer, dir: &Path, current: &str) -> anyhow::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    if let Some(p) = downloaded(i, dir) {
        return Ok(p);
    }
    let dest = dir.join(&i.name);
    // 古い版のインストーラーは消す（入れたときの記録 update.log は残す）
    for e in std::fs::read_dir(dir)?.flatten() {
        let p = e.path();
        if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("exe") || x.eq_ignore_ascii_case("part")) {
            let _ = std::fs::remove_file(p);
        }
    }
    let c = reqwest::Client::builder().timeout(Duration::from_secs(30 * 60)).user_agent(format!("lisorizon-winX/{current}")).build()?;
    let mut r = c.get(&i.url).send().await?;
    if !r.status().is_success() {
        anyhow::bail!("GitHub answered {}", r.status());
    }
    let part = dir.join(format!("{}.part", i.name));
    let mut f = std::fs::File::create(&part)?;
    let mut hash = Sha256::new();
    let mut total = 0u64;
    while let Some(chunk) = r.chunk().await? {
        total += chunk.len() as u64;
        // 大きすぎるものは取らない（いまのインストーラーは 20 MB ほど）
        if total > 500 * 1024 * 1024 {
            drop(f);
            let _ = std::fs::remove_file(&part);
            anyhow::bail!("the installer is too large");
        }
        hash.update(&chunk);
        std::io::Write::write_all(&mut f, &chunk)?;
    }
    drop(f);
    if hex(&hash.finalize()) != i.sha256 {
        let _ = std::fs::remove_file(&part);
        anyhow::bail!("the installer's SHA-256 doesn't match");
    }
    std::fs::rename(&part, &dest)?;
    Ok(dest)
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub fn sha256_file(p: &Path) -> std::io::Result<String> {
    let mut h = Sha256::new();
    let mut f = std::fs::File::open(p)?;
    std::io::copy(&mut f, &mut h)?;
    Ok(hex(&h.finalize()))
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
    fn finds_a_finished_download() {
        let dir = std::env::temp_dir().join(format!("lisorizon-updates-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("setup.exe");
        std::fs::write(&file, b"abc").unwrap();
        let mut i = Installer { name: "setup.exe".into(), url: String::new(), size: 3, sha256: sha256_file(&file).unwrap() };
        assert_eq!(downloaded(&i, &dir), Some(file.clone()));
        std::fs::write(&file, b"abcd").unwrap();
        assert_eq!(downloaded(&i, &dir), None);
        i.name = r"..\setup.exe".into();
        assert_eq!(downloaded(&i, &dir), None);
        std::fs::remove_dir_all(&dir).unwrap();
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

    #[test]
    fn finds_the_installer() {
        let dl = format!("https://github.com/{REPOSITORY}/releases/download/v1.2.0/");
        let sha = "ab".repeat(32);
        let body = format!(
            r#"{{"tag_name":"v1.2.0","html_url":"{}tag/v1.2.0","assets":[
              {{"name":"notes.txt","browser_download_url":"{dl}notes.txt","digest":"sha256:{sha}"}},
              {{"name":"lisorizon-winX_1.2.0_x64-setup.exe","browser_download_url":"{dl}lisorizon-winX_1.2.0_x64-setup.exe","size":5,"digest":"sha256:{sha}"}}]}}"#,
            pages()
        );
        let i = parse(body.as_bytes()).unwrap().installer.unwrap();
        assert_eq!(i.name, "lisorizon-winX_1.2.0_x64-setup.exe");
        assert_eq!(i.sha256, sha);
        // 別の場所や、SHA-256 の無いものは使わない
        let elsewhere = body.replace(&dl, "https://evil.example/");
        assert!(parse(elsewhere.as_bytes()).unwrap().installer.is_none());
        let unhashed = body.replace(&format!("sha256:{sha}"), "");
        assert!(parse(unhashed.as_bytes()).unwrap().installer.is_none());
    }

    #[tokio::test]
    async fn rejects_a_wrong_download() {
        let d = tempfile::tempdir().unwrap();
        let i = Installer { name: "x.exe".into(), url: "http://127.0.0.1:9/x.exe".into(), size: 1, sha256: "00".repeat(32) };
        std::fs::write(d.path().join("x.exe"), b"not it").unwrap();
        // 合わない古いものは使わず、取り直そうとして失敗する
        assert!(download(&i, d.path(), "0").await.is_err());
        assert!(!d.path().join("x.exe").exists());
    }
}
