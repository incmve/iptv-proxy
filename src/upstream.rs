//! HTTP client for everything that goes to the provider.

use std::time::Duration;

use reqwest::{Client, redirect};

/// Upper bound to establish a TCP/TLS connection to the provider.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// TCP keepalive on provider connections, so a connection to a provider
/// that vanished while the player was paused is still cleaned up.
pub const TCP_KEEPALIVE: Duration = Duration::from_secs(60);

/// One client = one connection pool (the Go version's FD-leak lesson).
/// No total request timeout: that would cut live streams and long movies.
///
/// `read_idle_timeout`:
/// - `None` for streams the *player* consumes at its own pace (movies,
///   series, catch-up, segments). The timer would also run while the player
///   is paused, and cut the movie after the pause (tested: 45 s pause broke
///   playback with a 30 s timeout). A dead provider shows as a stall to the
///   player, which reconnects itself.
/// - `Some(..)` for requests the proxy reads at full speed itself (API,
///   playlists, EPG, shared live): there a silent provider really is dead.
pub fn build(user_agent: &str, read_idle_timeout: Option<Duration>) -> reqwest::Result<Client> {
    let mut b = Client::builder()
        .user_agent(user_agent)
        .connect_timeout(CONNECT_TIMEOUT)
        .tcp_keepalive(TCP_KEEPALIVE)
        .pool_idle_timeout(Duration::from_secs(90))
        .pool_max_idle_per_host(10)
        // Providers commonly 302 a stream to a load-balancer host. reqwest
        // drops sensitive headers when a redirect changes host.
        .redirect(redirect::Policy::limited(5));
    if let Some(t) = read_idle_timeout {
        b = b.read_timeout(t);
    }
    b.build()
}

/// Remove every known secret from a string before it is logged.
pub fn redact(s: &str, secrets: &[&str]) -> String {
    let mut out = s.to_string();
    for sec in secrets.iter().filter(|s| s.len() >= 3) {
        out = out.replace(sec, "***");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redact_hides_credentials() {
        let s = "http://p:8000/movie/provuser/provpass/1.mkv";
        assert_eq!(
            redact(s, &["provuser", "provpass"]),
            "http://p:8000/movie/***/***/1.mkv"
        );
    }

    #[test]
    fn redact_ignores_tiny_values() {
        // A 1-2 char "secret" would shred the whole log line.
        assert_eq!(redact("abc/a/b", &["a"]), "abc/a/b");
    }
}
