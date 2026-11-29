//! Configuration from environment variables.
//!
//! The variable names are the same as the Go version, so the Rust proxy is a
//! drop-in replacement in an existing docker-compose file.

use std::env;
use std::fmt;

use url::Url;

/// A secret that never shows up in `Debug` output or logs.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    pub fn new(s: impl Into<String>) -> Self {
        Self(s.into())
    }
    pub fn expose(&self) -> &str {
        &self.0
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("***")
    }
}

#[derive(Debug, Clone)]
pub struct Config {
    /// Port the proxy listens on (`PORT`, default 8080).
    pub port: u16,
    /// Name or IP players use to reach the proxy; written into every link
    /// (`ADVERTISED_HOST`; the Go name `HOSTNAME` is accepted as fallback).
    pub advertised_host: String,
    /// Port written into rewritten URLs (`ADVERTISED_PORT`, default = `PORT`).
    pub advertised_port: u16,
    /// Write `https://` into rewritten URLs (`HTTPS`).
    pub https: bool,

    /// Credentials clients use to talk to this proxy (`USER` / `PASSWORD`).
    pub user: Secret,
    pub password: Secret,

    /// Provider (Xtream Codes) base URL, e.g. `http://provider:8000`.
    pub xtream_base_url: Url,
    pub xtream_user: Secret,
    pub xtream_password: Secret,

    /// User-Agent for the proxy's own provider API calls (`PROVIDER_USER_AGENT`).
    /// Stream requests forward the player's own User-Agent instead.
    pub provider_user_agent: String,

    /// Hours to cache `get.php` playlists (`M3U_CACHE_EXPIRATION`, default 1).
    pub m3u_cache_hours: u64,
    /// File name of the proxied playlist (`M3U_FILE_NAME`, default `iptv.m3u`).
    pub m3u_file_name: String,
    /// The original `M3U_URL` query (type, output, ...), used for
    /// `/{M3U_FILE_NAME}`. Credentials removed.
    pub m3u_params: Vec<(String, String)>,
    /// Cap per VOD stream in kbit/s (`VOD_THROTTLE_KBPS`, 0 = off).
    pub vod_throttle_kbps: u64,
    /// Minutes to cache `xmltv.php` (`XMLTV_CACHE_MINUTES`, default 60, 0 = off).
    pub xmltv_cache_minutes: u64,
    /// Where cached playlists/EPG are kept (`CACHE_DIR`).
    pub cache_dir: std::path::PathBuf,
    /// Seconds without data before the proxy gives up on a provider answer it
    /// reads itself (API, playlists, EPG, shared live) (`READ_IDLE_TIMEOUT`,
    /// default 30). Never applied to movies/series/catch-up/segments.
    pub read_idle_timeout_secs: u64,
    /// Hosts clients may contact directly (`SAFE_HOSTS`, comma-separated; a
    /// name also covers its subdomains). Default: none, so every URL in an
    /// answer is routed through the proxy, over the VPN.
    pub safe_hosts: Vec<String>,
    /// Share one provider connection per live MPEG-TS channel
    /// (`SHARE_LIVE_STREAMS`, default off).
    pub share_live: bool,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ConfigError {
    #[error("{0} is not set")]
    Missing(&'static str),
    #[error("{name} has an invalid value: {reason}")]
    Invalid { name: &'static str, reason: String },
}

/// Set-but-empty is different from unset (`SAFE_HOSTS=` = nothing is safe).
fn env_raw(name: &str, get: &impl Fn(&str) -> Option<String>) -> Option<String> {
    get(name).map(|v| v.trim().to_string())
}

/// Variables from the Go version that this version deliberately ignores.
const IGNORED: &[(&str, &str)] = &[
    ("GIN_MODE", "Go-only (web framework)"),
    (
        "BUFFER_ENABLED",
        "live buffering is not ported; see docs/DESIGN.md",
    ),
    ("BUFFER_DURATION", "live buffering is not ported"),
    ("BUFFER_MAX_MEMORY", "live buffering is not ported"),
    ("BUFFER_PRELOAD", "live buffering is not ported"),
    ("CUSTOM_ENDPOINT", "dropped; see docs/DESIGN.md"),
    ("CUSTOM_ID", "M3U-file mode is dropped"),
    (
        "XTREAM_API_GET",
        "dropped; get.php is always passed through",
    ),
];

impl Config {
    pub fn from_env() -> Result<Self, ConfigError> {
        Self::from_lookup(|k| env::var(k).ok())
    }

    /// Build the config from any key/value source (used by tests).
    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Result<Self, ConfigError> {
        let get_raw = |k: &str| get(k);
        let get = |k: &str| {
            get(k)
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        };

        for (name, why) in IGNORED {
            if get(name).is_some() {
                tracing::warn!("{name} is set but ignored: {why}");
            }
        }

        let port = parse_num(get("PORT"), "PORT", 8080u16)?;
        let advertised_port = match parse_num(get("ADVERTISED_PORT"), "ADVERTISED_PORT", 0u16)? {
            0 => port,
            p => p,
        };

        let user = Secret::new(get("USER").ok_or(ConfigError::Missing("USER"))?);
        let password = Secret::new(get("PASSWORD").ok_or(ConfigError::Missing("PASSWORD"))?);

        // Provider: explicit XTREAM_* variables win; otherwise take them from a
        // get.php M3U_URL, the same way the Go version does.
        let (xtream_base_url, xtream_user, xtream_password) = match (
            get("XTREAM_BASE_URL"),
            get("XTREAM_USER"),
            get("XTREAM_PASSWORD"),
        ) {
            (Some(base), Some(u), Some(p)) => (parse_base_url(&base, "XTREAM_BASE_URL")?, u, p),
            (None, None, None) => {
                let m3u = get("M3U_URL").ok_or(ConfigError::Missing(
                    "M3U_URL (or XTREAM_BASE_URL, XTREAM_USER and XTREAM_PASSWORD)",
                ))?;
                from_get_php(&m3u)?
            }
            _ => {
                return Err(ConfigError::Invalid {
                    name: "XTREAM_*",
                    reason:
                        "set all three of XTREAM_BASE_URL, XTREAM_USER, XTREAM_PASSWORD, or none"
                            .into(),
                });
            }
        };

        let user_ = Secret::new(xtream_user);
        let pass_ = Secret::new(xtream_password);

        Ok(Self {
            port,
            advertised_host: advertised_host(get("ADVERTISED_HOST"), get("HOSTNAME"))?,
            advertised_port,
            https: parse_bool(get("HTTPS")),
            user,
            password,
            xtream_base_url,
            xtream_user: user_,
            xtream_password: pass_,
            provider_user_agent: get("PROVIDER_USER_AGENT").unwrap_or_else(|| "iptv-proxy".into()),
            m3u_cache_hours: parse_num(get("M3U_CACHE_EXPIRATION"), "M3U_CACHE_EXPIRATION", 1u64)?,
            m3u_file_name: match get("M3U_FILE_NAME") {
                None => "iptv.m3u".into(),
                Some(n) if n.contains('/') || n.contains('{') || n.contains('}') => {
                    return Err(ConfigError::Invalid {
                        name: "M3U_FILE_NAME",
                        reason: "must be a plain file name (no /, { or })".into(),
                    });
                }
                Some(n) => n,
            },
            m3u_params: get("M3U_URL").map(|m| m3u_params(&m)).unwrap_or_default(),
            xmltv_cache_minutes: parse_num(
                get("XMLTV_CACHE_MINUTES"),
                "XMLTV_CACHE_MINUTES",
                60u64,
            )?,
            cache_dir: get("CACHE_DIR")
                .map(Into::into)
                .unwrap_or_else(|| std::env::temp_dir().join("iptv-proxy")),
            read_idle_timeout_secs: match parse_num(
                get("READ_IDLE_TIMEOUT"),
                "READ_IDLE_TIMEOUT",
                30u64,
            )? {
                0 => {
                    return Err(ConfigError::Invalid {
                        name: "READ_IDLE_TIMEOUT",
                        reason: "must be at least 1".into(),
                    });
                }
                n => n,
            },
            safe_hosts: match env_raw("SAFE_HOSTS", &get_raw) {
                // Default: nothing is safe, everything goes over the VPN.
                None => Vec::new(),
                Some(v) => v
                    .split(',')
                    .map(|h| {
                        h.trim()
                            .trim_start_matches("*.")
                            .trim_start_matches('.')
                            .to_ascii_lowercase()
                    })
                    .filter(|h| !h.is_empty())
                    .collect(),
            },
            vod_throttle_kbps: parse_num(get("VOD_THROTTLE_KBPS"), "VOD_THROTTLE_KBPS", 0u64)?,
            share_live: parse_bool(get("SHARE_LIVE_STREAMS")),
        })
    }

    /// `http(s)://hostname:port` as clients should see this proxy.
    pub fn public_base(&self) -> String {
        let scheme = if self.https { "https" } else { "http" };
        format!(
            "{scheme}://{}:{}",
            self.advertised_host, self.advertised_port
        )
    }
}

fn parse_num<T: std::str::FromStr>(
    v: Option<String>,
    name: &'static str,
    default: T,
) -> Result<T, ConfigError> {
    match v {
        None => Ok(default),
        Some(s) => s.parse().map_err(|_| ConfigError::Invalid {
            name,
            reason: format!("{s:?} is not a valid number"),
        }),
    }
}

fn parse_bool(v: Option<String>) -> bool {
    matches!(
        v.as_deref().map(str::to_ascii_lowercase).as_deref(),
        Some("1" | "true" | "yes" | "on")
    )
}

fn parse_base_url(s: &str, name: &'static str) -> Result<Url, ConfigError> {
    let u = Url::parse(s).map_err(|e| ConfigError::Invalid {
        name,
        reason: e.to_string(),
    })?;
    if !matches!(u.scheme(), "http" | "https") || u.host_str().is_none() {
        return Err(ConfigError::Invalid {
            name,
            reason: "must be an http(s) URL with a host".into(),
        });
    }
    // Keep scheme://host[:port] only.
    let mut base = u.clone();
    base.set_path("");
    base.set_query(None);
    base.set_fragment(None);
    Ok(base)
}

/// `ADVERTISED_HOST`, else the Go-era `HOSTNAME`. Docker sets `HOSTNAME` in
/// every container to the container's own id (12 hex characters); that value
/// would silently break every link, so it is refused.
fn advertised_host(adv: Option<String>, hostname: Option<String>) -> Result<String, ConfigError> {
    if let Some(h) = adv {
        return Ok(h);
    }
    match hostname {
        Some(h) if is_docker_id(&h) => Err(ConfigError::Invalid {
            name: "ADVERTISED_HOST",
            reason: format!(
                "not set, and HOSTNAME is {h:?}, which is Docker's container id, not an address players can reach; \
                 set ADVERTISED_HOST to the proxy's IP or name"
            ),
        }),
        Some(h) => {
            tracing::warn!("HOSTNAME is deprecated for this setting, use ADVERTISED_HOST");
            Ok(h)
        }
        None => Err(ConfigError::Missing(
            "ADVERTISED_HOST (the IP or name players use to reach the proxy)",
        )),
    }
}

fn is_docker_id(h: &str) -> bool {
    h.len() == 12
        && h.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

/// Query parameters of `M3U_URL` without the credentials.
fn m3u_params(m3u: &str) -> Vec<(String, String)> {
    Url::parse(m3u)
        .map(|u| {
            u.query_pairs()
                .filter(|(k, _)| k != "username" && k != "password")
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect()
        })
        .unwrap_or_default()
}

fn from_get_php(m3u: &str) -> Result<(Url, String, String), ConfigError> {
    let invalid = |reason: &str| ConfigError::Invalid {
        name: "M3U_URL",
        reason: reason.into(),
    };
    let u = Url::parse(m3u).map_err(|e| invalid(&e.to_string()))?;
    if !u.path().ends_with("/get.php") {
        return Err(invalid(
            "only Xtream get.php URLs are supported (M3U-file mode was dropped); \
             or set XTREAM_BASE_URL, XTREAM_USER and XTREAM_PASSWORD",
        ));
    }
    let q = |k: &str| {
        u.query_pairs()
            .find(|(n, _)| n == k)
            .map(|(_, v)| v.into_owned())
            .filter(|v| !v.is_empty())
    };
    let user = q("username").ok_or_else(|| invalid("get.php URL has no username"))?;
    let pass = q("password").ok_or_else(|| invalid("get.php URL has no password"))?;
    Ok((parse_base_url(m3u, "M3U_URL")?, user, pass))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn cfg(pairs: &[(&str, &str)]) -> Result<Config, ConfigError> {
        let m: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        Config::from_lookup(|k| m.get(k).cloned())
    }

    const BASE: &[(&str, &str)] = &[
        ("ADVERTISED_HOST", "192.168.0.58"),
        ("USER", "test"),
        ("PASSWORD", "testpassword"),
        (
            "M3U_URL",
            "http://prov.example:8000/get.php?username=pu&password=pp&type=m3u_plus&output=mpegts",
        ),
    ];

    #[test]
    fn derives_xtream_from_get_php() {
        let c = cfg(BASE).unwrap();
        assert_eq!(c.xtream_base_url.as_str(), "http://prov.example:8000/");
        assert_eq!(c.xtream_user.expose(), "pu");
        assert_eq!(c.xtream_password.expose(), "pp");
        assert_eq!(c.port, 8080);
        assert_eq!(c.advertised_port, 8080);
        assert_eq!(c.provider_user_agent, "iptv-proxy");
        assert_eq!(
            c.m3u_params,
            vec![
                ("type".into(), "m3u_plus".into()),
                ("output".into(), "mpegts".into())
            ]
        );
        assert_eq!(c.vod_throttle_kbps, 0);
        assert!(!c.share_live, "sharing must be off by default");
        assert!(
            c.safe_hosts.is_empty(),
            "default must send everything over the VPN"
        );
    }

    #[test]
    fn safe_hosts_override_and_empty() {
        let mut v = BASE.to_vec();
        v.push(("SAFE_HOSTS", " *.Example.org , .foo.net,"));
        assert_eq!(
            cfg(&v).unwrap().safe_hosts,
            vec!["example.org".to_string(), "foo.net".to_string()]
        );
        let mut v = BASE.to_vec();
        v.push(("SAFE_HOSTS", ""));
        assert!(cfg(&v).unwrap().safe_hosts.is_empty());
    }

    #[test]
    fn advertised_host_with_go_fallback_and_docker_id_refused() {
        let without: Vec<(&str, &str)> = BASE
            .iter()
            .copied()
            .filter(|(k, _)| *k != "ADVERTISED_HOST")
            .collect();
        // Go-era name still works.
        let mut v = without.clone();
        v.push(("HOSTNAME", "iptvproxy"));
        assert_eq!(cfg(&v).unwrap().advertised_host, "iptvproxy");
        // ADVERTISED_HOST wins.
        let mut v = BASE.to_vec();
        v.push(("HOSTNAME", "iptvproxy"));
        assert_eq!(cfg(&v).unwrap().advertised_host, "192.168.0.58");
        // Docker's automatic HOSTNAME (container id) is refused.
        let mut v = without.clone();
        v.push(("HOSTNAME", "3f2a9c1b7d4e"));
        assert!(matches!(
            cfg(&v).unwrap_err(),
            ConfigError::Invalid {
                name: "ADVERTISED_HOST",
                ..
            }
        ));
        // Nothing set at all.
        assert!(matches!(
            cfg(&without).unwrap_err(),
            ConfigError::Missing(_)
        ));
    }

    #[test]
    fn sharing_on_only_when_asked() {
        for (v, want) in [
            ("true", true),
            ("1", true),
            ("false", false),
            ("", false),
            ("nonsense", false),
        ] {
            let mut e = BASE.to_vec();
            e.push(("SHARE_LIVE_STREAMS", v));
            assert_eq!(cfg(&e).unwrap().share_live, want, "{v:?}");
        }
    }

    #[test]
    fn advertised_port_defaults_to_port() {
        let mut v = BASE.to_vec();
        v.push(("PORT", "8081"));
        assert_eq!(cfg(&v).unwrap().advertised_port, 8081);
        v.push(("ADVERTISED_PORT", "443"));
        assert_eq!(cfg(&v).unwrap().advertised_port, 443);
    }

    #[test]
    fn rejects_plain_m3u_and_partial_xtream() {
        let e = cfg(&[
            ("USER", "a"),
            ("PASSWORD", "b"),
            ("M3U_URL", "http://x/list.m3u"),
        ])
        .unwrap_err();
        assert!(matches!(
            e,
            ConfigError::Invalid {
                name: "M3U_URL",
                ..
            }
        ));
        let e = cfg(&[("USER", "a"), ("PASSWORD", "b"), ("XTREAM_USER", "u")]).unwrap_err();
        assert!(matches!(
            e,
            ConfigError::Invalid {
                name: "XTREAM_*",
                ..
            }
        ));
    }

    #[test]
    fn requires_proxy_credentials() {
        let v: Vec<(&str, &str)> = BASE.iter().copied().filter(|(k, _)| *k != "USER").collect();
        assert_eq!(cfg(&v).unwrap_err(), ConfigError::Missing("USER"));
    }

    #[test]
    fn secrets_are_not_in_debug_output() {
        let s = format!("{:?}", cfg(BASE).unwrap());
        assert!(!s.contains("testpassword") && !s.contains("\"pp\""));
    }
}
