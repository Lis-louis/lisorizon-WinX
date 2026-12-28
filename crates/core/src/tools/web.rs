//! Web で調べる。設定でオンにしたときだけ道具として出す

use super::basic::s;
use crate::access::WebRequest;
use crate::agent::{tool_err, AgentTool, ToolContext, ToolError, ToolOutput, ToolRisk, ToolSpec};
use crate::config::{SearchProvider, Web as WebConfig};
use crate::error::APIError;
use crate::lang::say;
use async_trait::async_trait;
use regex::Regex;
use serde_json::{json, Value};
use std::net::{IpAddr, ToSocketAddrs};
use std::sync::OnceLock;
use std::time::Duration;
use url::Url;

/// この PC の中・家のネットワークの機械には行かせない（lisorizon の API を動かされないように）
pub fn is_public(url: &Url) -> bool {
    if !matches!(url.scheme(), "http" | "https") {
        return false;
    }
    match url.host() {
        Some(url::Host::Domain(h)) => {
            let h = h.to_lowercase();
            !(h == "localhost" || h.ends_with(".localhost") || h.ends_with(".local") || h.ends_with(".internal") || h.ends_with(".lan") || h.ends_with(".home.arpa") || !h.contains('.'))
        }
        Some(url::Host::Ipv4(ip)) => ip_is_public(IpAddr::V4(ip)),
        Some(url::Host::Ipv6(ip)) => ip_is_public(IpAddr::V6(ip)),
        None => false,
    }
}

pub fn ip_is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => {
            let [a, b, ..] = v.octets();
            !(a == 0 || a == 10 || a == 127 || a >= 224 || (a == 169 && b == 254) || (a == 172 && (16..=31).contains(&b)) || (a == 192 && b == 168) || (a == 100 && (64..=127).contains(&b)))
        }
        IpAddr::V6(v) => {
            if let Some(v4) = v.to_ipv4_mapped() {
                return ip_is_public(IpAddr::V4(v4));
            }
            let s = v.segments();
            !(v.is_loopback() || v.is_unspecified() || (s[0] & 0xfe00) == 0xfc00 || (s[0] & 0xffc0) == 0xfe80 || (s[0] & 0xff00) == 0xff00)
        }
    }
}

/// 名前を引いた先も公か（名前を引くと 127.0.0.1 になる住所で、中に入られないように）
async fn resolves_public(url: &Url) -> bool {
    let Some(host) = url.host_str().map(String::from) else { return false };
    let port = url.port_or_known_default().unwrap_or(443);
    let host = host.trim_start_matches('[').trim_end_matches(']').to_string();
    tokio::task::spawn_blocking(move || match (host.as_str(), port).to_socket_addrs() {
        Ok(addrs) => {
            let list: Vec<_> = addrs.collect();
            !list.is_empty() && list.iter().all(|a| ip_is_public(a.ip()))
        }
        Err(_) => false,
    })
    .await
    .unwrap_or(false)
}

fn client() -> &'static reqwest::Client {
    static C: OnceLock<reqwest::Client> = OnceLock::new();
    C.get_or_init(|| {
        reqwest::Client::builder()
            .timeout(Duration::from_secs(40))
            .connect_timeout(Duration::from_secs(20))
            .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) lisorizon-winX")
            // 転送の先は自分で確かめる
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("http client")
    })
}

/// 公の住所だけを開く。転送の先も 1 つずつ確かめる
pub async fn get(url: &Url, headers: &[(&str, &str)], max_bytes: usize) -> Result<(Vec<u8>, String), ToolError> {
    let mut url = url.clone();
    for _ in 0..6 {
        if !is_public(&url) || !resolves_public(&url).await {
            return tool_err("Only public http(s) addresses can be opened.");
        }
        let mut r = client().get(url.clone()).header("Accept-Language", if crate::lang::is_japanese() { "ja,en;q=0.8" } else { "en" });
        for (k, v) in headers {
            r = r.header(*k, *v);
        }
        let mut resp = r.send().await.map_err(|e| ToolError(format!("Could not open the page: {e}")))?;
        let status = resp.status();
        if status.is_redirection() {
            let Some(loc) = resp.headers().get("location").and_then(|l| l.to_str().ok()) else { return tool_err("The site answered with a redirect but no address.") };
            url = url.join(loc).map_err(|_| ToolError("Bad redirect.".into()))?;
            continue;
        }
        if !status.is_success() {
            return tool_err(format!("The site answered {}.", status.as_u16()));
        }
        let ty = resp.headers().get("content-type").and_then(|t| t.to_str().ok()).unwrap_or("").to_string();
        let mut data = vec![];
        while let Some(chunk) = resp.chunk().await.map_err(|e| ToolError(e.to_string()))? {
            data.extend_from_slice(&chunk);
            if data.len() >= max_bytes {
                break;
            }
        }
        return Ok((data, ty));
    }
    tool_err("Too many redirects.")
}

fn re(p: &str) -> Regex {
    Regex::new(p).unwrap()
}

/// HTML から読める文を取り出す
pub fn text_from_html(html: &str) -> String {
    let mut s = html.to_string();
    for tag in ["script", "style", "noscript", "svg", "head", "nav", "footer"] {
        s = re(&format!(r"(?is)<{tag}[^>]*>.*?</{tag}>")).replace_all(&s, " ").to_string();
    }
    s = re(r"(?s)<!--.*?-->").replace_all(&s, " ").to_string();
    s = re(r"(?i)<(br|/p|/div|/li|/h[1-6]|/tr)[^>]*>").replace_all(&s, "\n").to_string();
    s = re(r"<[^>]+>").replace_all(&s, " ").to_string();
    s = decode_entities(&s);
    let spaces = re(r"[ \t\u{00a0}]+");
    let mut out: Vec<String> = vec![];
    for l in s.split('\n').map(|l| spaces.replace_all(l, " ").trim().to_string()) {
        if !l.is_empty() || out.last().map(|x| !x.is_empty()).unwrap_or(false) {
            out.push(l);
        }
    }
    out.join("\n").trim().to_string()
}

pub fn decode_entities(s: &str) -> String {
    let mut s = s.to_string();
    for (k, v) in [("&nbsp;", " "), ("&lt;", "<"), ("&gt;", ">"), ("&quot;", "\""), ("&#39;", "'"), ("&apos;", "'"), ("&#x27;", "'"), ("&#x2F;", "/")] {
        s = s.replace(k, v);
    }
    let num = re(r"&#(x?)([0-9a-fA-F]+);");
    let s = num
        .replace_all(&s, |c: &regex::Captures| {
            let hex = &c[1] == "x";
            u32::from_str_radix(&c[2], if hex { 16 } else { 10 }).ok().and_then(char::from_u32).map(String::from).unwrap_or_default()
        })
        .to_string();
    s.replace("&amp;", "&")
}

#[derive(Clone, Debug, PartialEq)]
pub struct Hit {
    pub title: String,
    pub url: String,
    pub snippet: String,
}

/// DuckDuckGo の HTML 版の結果を読む
pub fn parse_duckduckgo(html: &str) -> Vec<Hit> {
    let first = |pattern: &str, text: &str| -> Option<String> { Regex::new(pattern).ok()?.captures(text).map(|c| c[1].to_string()) };
    let mut hits = vec![];
    for block in html.split("result__body").skip(1) {
        let Some(tag) = first(r#"(?i)(<a[^>]*class="result__a"[^>]*>)"#, block) else { continue };
        let Some(mut link) = first(r#"href="([^"]*)""#, &tag).map(|l| decode_entities(&l)) else { continue };
        let Some(title) = first(r#"(?is)class="result__a"[^>]*>(.*?)</a>"#, block).map(|t| text_from_html(&t)).filter(|t| !t.is_empty()) else { continue };
        // //duckduckgo.com/l/?uddg=<本当の先>
        if let Some(i) = link.find("uddg=") {
            let real = link[i + 5..].split('&').next().unwrap_or("");
            link = percent_encoding::percent_decode_str(real).decode_utf8_lossy().to_string();
        }
        if link.starts_with("//") {
            link = format!("https:{link}");
        }
        if link.contains("duckduckgo.com/y.js") {
            continue;
        }
        let snippet = first(r#"(?is)class="result__snippet"[^>]*>(.*?)</(?:a|div)>"#, block).map(|t| text_from_html(&t)).unwrap_or_default();
        hits.push(Hit { title, url: link, snippet });
        if hits.len() >= 8 {
            break;
        }
    }
    hits
}

pub async fn search(q: &str, cfg: &WebConfig) -> Result<Vec<Hit>, ToolError> {
    match cfg.provider {
        SearchProvider::Duckduckgo => {
            let mut u = Url::parse("https://html.duckduckgo.com/html/").unwrap();
            u.query_pairs_mut().append_pair("q", q);
            let (d, _) = get(&u, &[], 3 * 1024 * 1024).await?;
            Ok(parse_duckduckgo(&String::from_utf8_lossy(&d)))
        }
        SearchProvider::Brave => {
            if cfg.brave_key.is_empty() {
                return tool_err("Set a Brave Search API key in Settings → Web.");
            }
            let mut u = Url::parse("https://api.search.brave.com/res/v1/web/search").unwrap();
            u.query_pairs_mut().append_pair("q", q).append_pair("count", "8");
            let (d, _) = get(&u, &[("X-Subscription-Token", &cfg.brave_key), ("Accept", "application/json")], 3 * 1024 * 1024).await?;
            let v: Value = serde_json::from_slice(&d).unwrap_or(Value::Null);
            Ok(v.pointer("/web/results")
                .and_then(Value::as_array)
                .map(|list| {
                    list.iter()
                        .filter_map(|r| Some(Hit { title: text_from_html(r["title"].as_str()?), url: r["url"].as_str()?.into(), snippet: text_from_html(r["description"].as_str().unwrap_or("")) }))
                        .collect()
                })
                .unwrap_or_default())
        }
        SearchProvider::Searxng => {
            let Ok(mut u) = Url::parse(cfg.searxng_url.trim()) else { return tool_err("Set a SearXNG address in Settings → Web.") };
            // SearXNG は自分で立てることが多いので、家のネットワークも許す（この PC の中は許さない）
            let host = u.host_str().unwrap_or("").trim_matches(['[', ']']).to_lowercase();
            if host.is_empty() || ["localhost", "127.0.0.1", "::1"].contains(&host.as_str()) || host.starts_with("127.") {
                return tool_err("The SearXNG address is not allowed.");
            }
            let path = u.path().trim_end_matches('/').to_string() + "/search";
            u.set_path(&path);
            u.query_pairs_mut().append_pair("q", q).append_pair("format", "json");
            let resp = client().get(u).send().await.map_err(|e| ToolError(e.to_string()))?;
            let v: Value = resp.json().await.unwrap_or(Value::Null);
            Ok(v["results"]
                .as_array()
                .map(|l| l.iter().take(8).filter_map(|r| Some(Hit { title: r["title"].as_str()?.into(), url: r["url"].as_str()?.into(), snippet: r["content"].as_str().unwrap_or("").into() })).collect())
                .unwrap_or_default())
        }
    }
}

/// ページの文字。役所などのページには Shift_JIS・EUC-JP のものがあるので、書いてある文字コードで読む
fn decode(d: &[u8], content_type: &str) -> String {
    if let Ok(s) = std::str::from_utf8(d) {
        return s.to_string();
    }
    let head = format!("{content_type}\n{}", String::from_utf8_lossy(&d[..d.len().min(2048)]));
    let name = Regex::new(r#"(?i)charset\s*=\s*["']?([A-Za-z0-9_\-]+)"#).ok().and_then(|re| re.captures(&head).map(|c| c[1].to_string()));
    match name.and_then(|n| encoding_rs::Encoding::for_label(n.as_bytes())) {
        Some(e) => e.decode(d).0.to_string(),
        None => String::from_utf8_lossy(d).to_string(),
    }
}

/// ページの、読める文
async fn page(url: &Url) -> Result<String, ToolError> {
    let (d, ty) = get(url, &[], 3 * 1024 * 1024).await?;
    let body = decode(&d, &ty);
    let text = if ty.contains("html") || body.chars().take(500).collect::<String>().to_lowercase().contains("<html") { text_from_html(&body) } else { body };
    Ok(text.chars().take(20_000).collect())
}

/// API からの頼みに答える。アプリの中の道具と同じ設定（切ってあれば断る）・同じ住所の検査を使う
pub async fn answer(r: WebRequest, cfg: &WebConfig) -> Result<Value, APIError> {
    if !cfg.enabled {
        let mut e = APIError::new(403, "web access is turned off in lisorizon settings");
        e.code = Some(APIError::WEB_DISABLED.into());
        return Err(e);
    }
    let bad = |e: ToolError| APIError::new(502, e.0);
    match r {
        WebRequest::Search(q) => {
            let hits = search(&q, cfg).await.map_err(bad)?;
            Ok(json!({"results": hits.iter().map(|h| json!({"title": h.title, "url": h.url, "snippet": h.snippet})).collect::<Vec<_>>()}))
        }
        WebRequest::Fetch(u) => {
            let url = Url::parse(&u).ok().filter(is_public).ok_or_else(|| APIError::new(400, "only public http(s) addresses can be opened"))?;
            Ok(json!({"url": u, "text": page(&url).await.map_err(bad)?}))
        }
    }
}

pub struct WebSearchTool(ToolSpec);
impl Default for WebSearchTool {
    fn default() -> Self {
        WebSearchTool(ToolSpec {
            name: "web_search".into(),
            description: "Search the web. Returns titles, addresses and short snippets. Use web_fetch to read a page.".into(),
            parameters: json!({"type": "object", "properties": {"query": {"type": "string", "description": "What to search for."}}, "required": ["query"]}),
            risk: ToolRisk::Network,
        })
    }
}
#[async_trait]
impl AgentTool for WebSearchTool {
    fn spec(&self) -> &ToolSpec {
        &self.0
    }
    fn summary(&self, a: &Value) -> String {
        format!("{}：{}", say("Web で調べる", "Search the web"), s(a, "query").unwrap_or(""))
    }
    async fn run(&self, a: &Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        let Some(q) = s(a, "query").filter(|q| !q.is_empty()) else { return tool_err("query is required.") };
        let hits = search(q, &ctx.config.web).await?;
        if hits.is_empty() {
            return Ok(ToolOutput::new("No results."));
        }
        Ok(ToolOutput::new(hits.iter().enumerate().map(|(i, h)| format!("{}. {}\n   {}\n   {}", i + 1, h.title, h.url, h.snippet)).collect::<Vec<_>>().join("\n")))
    }
}

pub struct WebFetchTool(ToolSpec);
impl Default for WebFetchTool {
    fn default() -> Self {
        WebFetchTool(ToolSpec {
            name: "web_fetch".into(),
            description: "Read a public web page and return its text.".into(),
            parameters: json!({"type": "object", "properties": {"url": {"type": "string", "description": "The http(s) address."}}, "required": ["url"]}),
            risk: ToolRisk::Network,
        })
    }
}
#[async_trait]
impl AgentTool for WebFetchTool {
    fn spec(&self) -> &ToolSpec {
        &self.0
    }
    fn summary(&self, a: &Value) -> String {
        format!("{}：{}", say("Web のページを読む", "Read a web page"), s(a, "url").unwrap_or(""))
    }
    async fn run(&self, a: &Value, _ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        let Some(u) = s(a, "url").and_then(|u| Url::parse(u).ok()) else { return tool_err("url is required.") };
        Ok(ToolOutput::new(page(&u).await?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_addresses_only() {
        let p = |s: &str| is_public(&Url::parse(s).unwrap());
        assert!(p("https://example.com/x"));
        assert!(!p("http://localhost:8081/v1"));
        assert!(!p("http://127.0.0.1:8081"));
        assert!(!p("http://192.168.1.2"));
        assert!(!p("http://[::1]/"));
        assert!(!p("http://[::ffff:127.0.0.1]/"));
        assert!(!p("file:///C:/Windows/win.ini"));
        assert!(!p("http://printer/"));
    }

    #[test]
    fn reads_japanese_encodings() {
        // 統計①（①は Windows の拡張）
        assert_eq!(decode(&[0x93, 0x9D, 0x8C, 0x76, 0x87, 0x40], "text/html; charset=Shift_JIS"), "統計①");
        assert!(decode(&[b"<meta charset=\"euc-jp\">".as_slice(), &[0xC5, 0xFD, 0xB7, 0xD7]].concat(), "text/html").ends_with("統計"));
        assert_eq!(decode("統計".as_bytes(), "text/html; charset=Shift_JIS"), "統計");
    }

    /// API から Web を使う頼み。ネットにはつながない
    #[test]
    fn api_requests_follow_the_settings() {
        let run = |r, cfg: &WebConfig| futures::executor::block_on(answer(r, cfg)).unwrap_err();
        let mut cfg = WebConfig { enabled: false, ..Default::default() };
        let e = run(WebRequest::Search("x".into()), &cfg);
        assert_eq!((e.status, e.code.as_deref()), (403, Some("web_disabled")));
        cfg.enabled = true;
        for u in ["http://127.0.0.1:8081/v1/models", "http://192.168.1.1/", "file:///C:/Windows/win.ini", "http://printer/", "x"] {
            assert_eq!(run(WebRequest::Fetch(u.into()), &cfg).status, 400, "{u}");
        }
    }

    #[test]
    fn html_to_text() {
        let t = text_from_html("<html><head><title>x</title></head><body><script>bad()</script><p>Hello&nbsp;<b>world</b></p><p>&#12354;&amp;</p></body></html>");
        assert_eq!(t, "Hello world\nあ&");
    }

    #[test]
    fn duckduckgo_results() {
        let html = r##"<div class="result__body"><a rel="nofollow" class="result__a" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fexample.com%2Fa&amp;rut=x">Example <b>A</b></a><a class="result__snippet" href="#">Snippet A</a></div>"##;
        let hits = parse_duckduckgo(html);
        assert_eq!(hits, vec![Hit { title: "Example A".into(), url: "https://example.com/a".into(), snippet: "Snippet A".into() }]);
    }
}
