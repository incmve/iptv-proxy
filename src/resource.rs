//! Everything over the VPN: every URL in an answer that points somewhere
//! other than the proxy itself or a safe host (`SAFE_HOSTS`) is replaced by a
//! proxy link, `/resource/<sig>/<token>/<name>`. The player then fetches it
//! through the proxy, so through the VPN: images, EPG icons, CDN segments,
//! HLS keys, direct links. No exceptions.
//!
//! - `token` is the original URL, base64url. Provider credentials in it are
//!   replaced by placeholders first, so a client can't read them from a link;
//!   the proxy fills them back in when it fetches.
//! - `sig` is an HMAC of the token, keyed with the proxy password: the proxy
//!   only fetches links it created itself, so nobody on the LAN can use it to
//!   fetch arbitrary addresses.
//! - Provider stream URLs (`/live/<user>/<pass>/...` on the provider host) are
//!   left for the credential rewriter, which points them at the proxy's own
//!   stream routes (shared live, HLS handling, ...).

use axum::{
    extract::{Path, State},
    http::{HeaderMap, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use bytes::Bytes;
use futures_util::Stream;
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use url::Url;

use crate::{Shared, config::Config, live, stream};

const PU_MARK: &str = "__PROVIDER_USER__";
const PP_MARK: &str = "__PROVIDER_PASS__";
/// A URL longer than this (without a terminator) is passed on untouched.
const MAX_URL: usize = 8192;
const SIG_BYTES: usize = 16;

#[derive(Clone)]
pub struct Links {
    key: Vec<u8>,
    safe: Vec<String>,
    public: String,
    own_host: String,
    own_port: u16,
    provider: Url,
    pu: String,
    pp: String,
}

/// What to do with one URL found in an answer.
#[derive(Debug, PartialEq, Eq)]
pub enum Decision {
    /// The proxy itself, a safe host, or a provider stream URL (handled by
    /// the credential rewriter): leave it.
    Keep,
    /// Route through the proxy: this is the path of the link.
    Proxy(String),
}

impl Links {
    pub fn new(cfg: &Config) -> Self {
        Self {
            key: cfg.password.expose().as_bytes().to_vec(),
            safe: cfg.safe_hosts.clone(),
            public: cfg.public_base(),
            own_host: cfg.advertised_host.to_ascii_lowercase(),
            own_port: cfg.advertised_port,
            provider: cfg.xtream_base_url.clone(),
            pu: cfg.xtream_user.expose().to_string(),
            pp: cfg.xtream_password.expose().to_string(),
        }
    }

    pub fn is_safe(&self, host: &str) -> bool {
        let h = host.trim_end_matches('.').to_ascii_lowercase();
        self.safe
            .iter()
            .any(|s| h == *s || h.ends_with(&format!(".{s}")))
    }

    fn is_own(&self, u: &Url) -> bool {
        u.host_str()
            .is_some_and(|h| h.eq_ignore_ascii_case(&self.own_host))
            && u.port_or_known_default() == Some(self.own_port)
    }

    fn is_provider_stream(&self, u: &Url) -> bool {
        let p = &self.provider;
        let same = u.scheme() == p.scheme()
            && u.host_str() == p.host_str()
            && u.port_or_known_default() == p.port_or_known_default();
        if !same {
            return false;
        }
        let segs: Vec<&str> = u.path_segments().map(|s| s.collect()).unwrap_or_default();
        let in_path = segs.windows(2).any(|w| w[0] == self.pu && w[1] == self.pp);
        let in_query = u
            .query_pairs()
            .any(|(k, v)| k == "username" && v == self.pu)
            && u.query_pairs()
                .any(|(k, v)| k == "password" && v == self.pp);
        in_path || in_query
    }

    pub fn decide(&self, url: &str) -> Decision {
        let Ok(u) = Url::parse(url) else {
            return Decision::Keep;
        };
        if !matches!(u.scheme(), "http" | "https") || u.host_str().is_none() {
            return Decision::Keep;
        }
        if self.is_own(&u)
            || self.is_provider_stream(&u)
            || self.is_safe(u.host_str().unwrap_or(""))
        {
            return Decision::Keep;
        }
        Decision::Proxy(self.link_path(&u))
    }

    /// `/resource/<sig>/<token>/<name>` for `u`.
    pub fn link_path(&self, u: &Url) -> String {
        let marked = self.mark(u);
        let token = B64.encode(marked.as_str());
        let sig = B64.encode(&self.mac(token.as_bytes())[..SIG_BYTES]);
        let name: String = u
            .path_segments()
            .and_then(|mut s| s.next_back())
            .unwrap_or("")
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
            .take(64)
            .collect();
        let name = if name.is_empty() {
            "r".to_string()
        } else {
            name
        };
        format!("/resource/{sig}/{token}/{name}")
    }

    /// Absolute link, for answers the player reads from anywhere.
    pub fn link(&self, path: &str) -> String {
        format!("{}{path}", self.public)
    }

    /// Verify a link and return the URL to fetch (credentials filled in).
    pub fn resolve(&self, sig: &str, token: &str) -> Option<Url> {
        let want = B64.decode(sig).ok()?;
        if want.len() != SIG_BYTES {
            return None;
        }
        let mut m = Hmac::<Sha256>::new_from_slice(&self.key).ok()?;
        m.update(b"iptv-proxy resource v1\0");
        m.update(token.as_bytes());
        m.verify_truncated_left(&want).ok()?;
        let s = String::from_utf8(B64.decode(token).ok()?).ok()?;
        let u = Url::parse(&s).ok()?;
        matches!(u.scheme(), "http" | "https").then(|| self.unmark(&u))
    }

    fn mac(&self, data: &[u8]) -> Vec<u8> {
        let mut m = Hmac::<Sha256>::new_from_slice(&self.key).expect("any key length");
        m.update(b"iptv-proxy resource v1\0");
        m.update(data);
        m.finalize().into_bytes().to_vec()
    }

    /// Provider credentials -> placeholders (path segments and query values).
    fn mark(&self, u: &Url) -> Url {
        self.swap(u, &self.pu, PU_MARK, &self.pp, PP_MARK)
    }

    fn unmark(&self, u: &Url) -> Url {
        self.swap(u, PU_MARK, &self.pu, PP_MARK, &self.pp)
    }

    fn swap(&self, u: &Url, a: &str, a2: &str, b: &str, b2: &str) -> Url {
        let mut out = u.clone();
        let pick = |s: &str| {
            if s == a {
                a2.to_string()
            } else if s == b {
                b2.to_string()
            } else {
                s.to_string()
            }
        };
        if let Some(segs) = u.path_segments() {
            let segs: Vec<String> = segs.map(pick).collect();
            if let Ok(mut m) = out.path_segments_mut() {
                m.clear().extend(segs.iter().map(String::as_str));
            }
        }
        if u.query().is_some() {
            let pairs: Vec<(String, String)> = u
                .query_pairs()
                .map(|(k, v)| (k.into_owned(), pick(&v)))
                .collect();
            out.query_pairs_mut().clear().extend_pairs(pairs);
        }
        out
    }

    /// Scan a text buffer for URLs. Returns (bytes to emit, bytes to keep for
    /// the next chunk). A URL cut off at the end of the buffer is kept back.
    fn process(&self, buf: &[u8], last: bool) -> (Vec<u8>, Vec<u8>) {
        let mut out = Vec::with_capacity(buf.len() + 64);
        let mut pos = 0;
        let mut i = 0;
        while let Some(off) = find(&buf[i..], b"http") {
            let s = i + off;
            let rest = &buf[s..];
            let prefixes: [&[u8]; 4] = [b"http://", b"https://", b"http:\\/\\/", b"https:\\/\\/"];
            let prefix_ok = prefixes.iter().any(|p| rest.starts_with(p));
            if !prefix_ok {
                // Could be a prefix cut off at the buffer end ("http:", "https:\").
                if !last
                    && prefixes
                        .iter()
                        .any(|p| rest.len() < p.len() && p.starts_with(rest))
                {
                    out.extend_from_slice(&buf[pos..s]);
                    return (out, buf[s..].to_vec());
                }
                i = s + 4;
                continue;
            }
            let end = url_end(buf, s);
            let e = match end {
                Some(e) => e,
                None if last || buf.len() - s > MAX_URL => buf.len(),
                None => {
                    // URL may continue in the next chunk.
                    out.extend_from_slice(&buf[pos..s]);
                    return (out, buf[s..].to_vec());
                }
            };
            let raw = String::from_utf8_lossy(&buf[s..e]);
            let url = raw.replace("\\/", "/").replace("&amp;", "&");
            out.extend_from_slice(&buf[pos..s]);
            match self.decide(&url) {
                Decision::Keep => out.extend_from_slice(&buf[s..e]),
                Decision::Proxy(path) => out.extend_from_slice(self.link(&path).as_bytes()),
            }
            pos = e;
            i = e;
        }
        // Keep back a possible "http" start split over the chunk border.
        let keep = if last { 0 } else { 3.min(buf.len() - pos) };
        let cut = buf.len() - keep;
        out.extend_from_slice(&buf[pos..cut]);
        (out, buf[cut..].to_vec())
    }

    pub fn rewrite_all(&self, input: &[u8]) -> Vec<u8> {
        self.process(input, true).0
    }

    pub fn rewrite_stream<S, E>(
        &self,
        input: S,
    ) -> impl Stream<Item = Result<Bytes, E>> + Send + 'static
    where
        S: Stream<Item = Result<Bytes, E>> + Send + 'static,
        E: Send + 'static,
    {
        let me = self.clone();
        crate::rewrite::chunked(input, move |buf, last| me.process(buf, last))
    }
}

/// End of the URL starting at `s`: the first terminator. A backslash only
/// belongs to the URL as the JSON escape `\/`.
fn url_end(buf: &[u8], s: usize) -> Option<usize> {
    let mut j = s;
    while j < buf.len() {
        match buf[j] {
            b'"' | b'\'' | b'<' | b'>' | b' ' | b'\t' | b'\r' | b'\n' | b'|' => return Some(j),
            b'\\' => match buf.get(j + 1) {
                Some(b'/') => j += 2,
                Some(_) => return Some(j),
                None => return None,
            },
            _ => j += 1,
        }
    }
    None
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// `/resource/{sig}/{token}/{name}` and `/resource/{sig}/{token}`
pub async fn handler(
    State(st): State<Shared>,
    method: Method,
    Path(parts): Path<Vec<(String, String)>>,
    headers: HeaderMap,
) -> Response {
    let get = |k: &str| {
        parts
            .iter()
            .find(|(n, _)| n == k)
            .map(|(_, v)| v.as_str())
            .unwrap_or("")
    };
    let Some(url) = st.links.resolve(get("sig"), get("token")) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    tracing::debug!("resource {}", st.redact(url.as_str()));

    let looks_like_playlist = url.path().ends_with(".m3u8");
    if method == Method::GET && looks_like_playlist {
        return live::playlist_external(&st, url, &headers).await;
    }
    let resp = match stream::open(&st, &st.http, method.clone(), url, Some(&headers)).await {
        Ok(r) => r,
        Err(e) => return e.into_response(),
    };
    let is_playlist = resp
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|c| c.to_ascii_lowercase().contains("mpegurl"));
    if method == Method::GET && is_playlist && resp.status().is_success() {
        let final_url = resp.url().clone();
        return live::rewrite_external_response(&st, resp, final_url).await;
    }
    stream::passthrough(resp, &method, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// Links with the old safe-host list, to test the SAFE_HOSTS option.
    fn links() -> Links {
        links_with(Some(
            "image.tmdb.org,m.media-amazon.com,tvmeter.nl,filmvandaag.nl,moviemeter.nl,wikimedia.org,thetvdb.com,logos-world.net,motorsport.com,s-bol.com,smartvod.com",
        ))
    }

    fn links_with(safe: Option<&str>) -> Links {
        let mut env: HashMap<&str, &str> = HashMap::from([
            ("USER", "test"),
            ("PASSWORD", "testpassword"),
            ("ADVERTISED_HOST", "iptvproxy"),
            ("PORT", "8081"),
            (
                "M3U_URL",
                "http://prov.example:8000/get.php?username=provuser&password=provpass",
            ),
        ]);
        if let Some(v) = safe {
            env.insert("SAFE_HOSTS", v);
        }
        Links::new(&Config::from_lookup(|k| env.get(k).map(|v| v.to_string())).unwrap())
    }

    fn s(v: Vec<u8>) -> String {
        String::from_utf8(v).unwrap()
    }

    #[test]
    fn safe_hosts_and_subdomains_stay_direct() {
        let l = links();
        for u in [
            "https://image.tmdb.org/t/p/w600/a.jpg",
            "https://www.tvmeter.nl/images/1.jpg",
            "https://upload.wikimedia.org/x.png",
            "https://img-opt.cdn.smartvod.com/x.jpg",
            "https://artworks.thetvdb.com/x.jpg",
        ] {
            assert_eq!(l.decide(u), Decision::Keep, "{u}");
        }
        // Look-alikes are not safe.
        for u in [
            "https://eviltmdb.org/x.jpg",
            "https://image.tmdb.org.evil.com/x.jpg",
            "https://nottvmeter.nl/x",
        ] {
            assert!(matches!(l.decide(u), Decision::Proxy(_)), "{u}");
        }
    }

    #[test]
    fn default_sends_everything_over_the_vpn_even_tmdb() {
        let l = links_with(None);
        for u in [
            "https://image.tmdb.org/t/p/w600/a.jpg",
            "https://upload.wikimedia.org/x.png",
        ] {
            assert!(matches!(l.decide(u), Decision::Proxy(_)), "{u}");
        }
        // Own links and provider streams are still left to the rewriter.
        assert_eq!(
            l.decide("http://iptvproxy:8081/movie/test/testpassword/1.mkv"),
            Decision::Keep
        );
        assert_eq!(
            l.decide("http://prov.example:8000/live/provuser/provpass/5.ts"),
            Decision::Keep
        );
    }

    #[test]
    fn provider_images_and_unknown_hosts_go_through_the_proxy() {
        let l = links();
        for u in [
            "http://78.46.72.245:8000/images/086875d4.jpg",
            "http://prov.example:8000/images/a.png",
            "http://xplatinmedia.com:8080/logo.png",
            "http://cdn.other/x/20_3.ts",
        ] {
            assert!(matches!(l.decide(u), Decision::Proxy(_)), "{u}");
        }
    }

    #[test]
    fn own_links_and_provider_stream_urls_are_left_for_the_rewriter() {
        let l = links();
        assert_eq!(
            l.decide("http://iptvproxy:8081/movie/test/testpassword/1.mkv"),
            Decision::Keep
        );
        assert_eq!(
            l.decide("http://prov.example:8000/live/provuser/provpass/5.ts"),
            Decision::Keep
        );
        assert_eq!(
            l.decide("http://prov.example:8000/provuser/provpass/5"),
            Decision::Keep
        );
        assert_eq!(
            l.decide("http://prov.example:8000/streaming/timeshift.php?username=provuser&password=provpass&stream=5"),
            Decision::Keep
        );
    }

    #[test]
    fn link_hides_credentials_and_round_trips() {
        let l = links();
        let u = Url::parse("http://lb.other:8080/movie/provuser/provpass/1.mkv?token=x&u=provuser")
            .unwrap();
        let path = l.link_path(&u);
        let parts: Vec<&str> = path.split('/').collect();
        assert_eq!(parts[1], "resource");
        let decoded = String::from_utf8(B64.decode(parts[3]).unwrap()).unwrap();
        assert!(
            !decoded.contains("provuser") && !decoded.contains("provpass"),
            "{decoded}"
        );
        assert_eq!(parts[4], "1.mkv");
        assert_eq!(l.resolve(parts[2], parts[3]).unwrap(), u);
    }

    #[test]
    fn forged_or_tampered_links_are_refused() {
        let l = links();
        let path = l.link_path(&Url::parse("http://xplatinmedia.com:8080/a.png").unwrap());
        let parts: Vec<&str> = path.split('/').collect();
        // Someone on the LAN tries to make the proxy fetch the router.
        let evil = B64.encode("http://192.168.0.1/admin");
        assert!(l.resolve(parts[2], &evil).is_none());
        assert!(l.resolve("AAAAAAAAAAAAAAAAAAAAAA", parts[3]).is_none());
        assert!(l.resolve("short", parts[3]).is_none());
    }

    #[test]
    fn rewrites_json_escaped_xml_and_m3u_text() {
        let l = links();
        let json = r#"{"cover":"http:\/\/78.46.72.245:8000\/images\/a.jpg","safe":"https:\/\/image.tmdb.org\/t\/a.jpg"}"#;
        let out = s(l.rewrite_all(json.as_bytes()));
        assert!(
            out.contains(r#""cover":"http://iptvproxy:8081/resource/"#),
            "{out}"
        );
        assert!(
            out.contains(r#""safe":"https:\/\/image.tmdb.org\/t\/a.jpg""#),
            "{out}"
        );
        assert!(serde_json::from_str::<serde_json::Value>(&out).is_ok());

        let xml = r#"<icon src="http://epg.quantus.one/l.png?a=1&amp;b=2"/>"#;
        let out = s(l.rewrite_all(xml.as_bytes()));
        assert!(
            out.starts_with(r#"<icon src="http://iptvproxy:8081/resource/"#),
            "{out}"
        );
        let path = out
            .split('"')
            .nth(1)
            .unwrap()
            .trim_start_matches("http://iptvproxy:8081");
        let p: Vec<&str> = path.split('/').collect();
        assert_eq!(
            l.resolve(p[2], p[3]).unwrap().as_str(),
            "http://epg.quantus.one/l.png?a=1&b=2"
        );

        let m3u = "#EXTINF:-1 tvg-logo=\"http://silvertv.net:1997/x.png\",Ch\nhttp://prov.example:8000/live/provuser/provpass/5.ts\n";
        let out = s(l.rewrite_all(m3u.as_bytes()));
        assert!(
            out.contains("tvg-logo=\"http://iptvproxy:8081/resource/"),
            "{out}"
        );
        assert!(
            out.contains("\nhttp://prov.example:8000/live/provuser/provpass/5.ts\n"),
            "stream URL is the rewriter's job"
        );
    }

    #[tokio::test]
    async fn url_split_across_chunks_is_still_found() {
        use futures_util::StreamExt;
        let l = links();
        let text = r#"{"a":"http:\/\/78.46.72.245:8000\/images\/a.jpg","b":"x"} "#.repeat(40);
        let expected = s(l.rewrite_all(text.as_bytes()));
        assert!(expected.matches("/resource/").count() == 40);
        for size in 1..90 {
            let chunks: Vec<Result<Bytes, ()>> = text
                .as_bytes()
                .chunks(size)
                .map(|c| Ok(Bytes::copy_from_slice(c)))
                .collect();
            let out: Vec<u8> = l
                .rewrite_stream(futures_util::stream::iter(chunks))
                .map(|c| c.unwrap().to_vec())
                .concat()
                .await;
            assert_eq!(s(out), expected, "chunk size {size}");
        }
    }
}
