//! Milestones 3 (live + HLS) and 4 (shared live streams).
mod common;
use std::{sync::atomic::Ordering, time::Duration};

use common::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

// ---------- HLS ----------

#[tokio::test]
async fn hls_via_302_to_load_balancer() {
    let e = setup().await;
    let r = e
        .client
        .get(format!("{}/live/{USER}/{PASS}/10.m3u8", e.base))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let pl = r.text().await.unwrap();
    assert!(pl.contains("\n/hls/tok123/10_1.ts\n"), "{pl}");
    assert!(!pl.contains(PU) && !pl.contains(PP));

    // The segment must be fetched from the load balancer, not the provider.
    let seg = e
        .client
        .get(format!("{}/hls/tok123/10_1.ts", e.base))
        .send()
        .await
        .unwrap();
    assert_eq!(
        seg.text().await.unwrap(),
        "seg tok123 10_1.ts via localhost"
    );
}

#[tokio::test]
async fn hls_answered_with_200_keeps_its_body() {
    let e = setup().await;
    let r = e
        .client
        .get(format!("{}/live/{USER}/{PASS}/20.m3u8", e.base))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let pl = r.text().await.unwrap();
    // Relative and provider-absolute segments become proxy paths; everything
    // else (CDN segment, key, CDN variant playlist) goes through /resource.
    assert!(
        pl.contains(&format!("\n/live/{USER}/{PASS}/20_1.ts\n")),
        "{pl}"
    );
    assert!(pl.contains("\n/hls/tok/20_2.ts\n"), "{pl}");
    assert!(
        !pl.contains("cdn.other") && !pl.contains("keys.other") && !pl.contains("localhost"),
        "{pl}"
    );
    assert!(
        pl.contains("#EXT-X-KEY:METHOD=AES-128,URI=\"/resource/"),
        "{pl}"
    );
    assert!(pl.contains(",IV=0x1\n"), "rest of the tag line lost: {pl}");
    assert_eq!(
        pl.lines().filter(|l| l.starts_with("/resource/")).count(),
        2,
        "{pl}"
    );

    let seg = e
        .client
        .get(format!("{}/live/{USER}/{PASS}/20_1.ts", e.base))
        .send()
        .await
        .unwrap();
    assert_eq!(seg.text().await.unwrap(), "seg 20_1");
    let seg = e
        .client
        .get(format!("{}/hls/tok/20_2.ts", e.base))
        .send()
        .await
        .unwrap();
    assert_eq!(seg.text().await.unwrap(), "seg tok 20_2.ts via 127.0.0.1");
}

#[tokio::test]
async fn hls_needs_proxy_credentials() {
    let e = setup().await;
    let r = e
        .client
        .get(format!("{}/live/{USER}/wrong/10.m3u8", e.base))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
}

#[tokio::test]
async fn play_token_is_relayed() {
    let e = setup().await;
    let r = e
        .client
        .get(format!("{}/play/abc/ts", e.base))
        .send()
        .await
        .unwrap();
    assert_eq!(r.text().await.unwrap(), "play abc ts");
}

#[tokio::test]
async fn provider_error_is_passed_to_player() {
    let e = setup().await;
    let r = e
        .client
        .get(format!("{}/live/{USER}/{PASS}/404.ts", e.base))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 404);
}

// ---------- shared live TS (SHARE_LIVE_STREAMS=true) ----------

async fn setup_shared() -> Env {
    setup_with(&[("SHARE_LIVE_STREAMS", "true")]).await
}

/// A raw player: sends the request and returns the socket after the headers.
async fn player(base: &str, path: &str) -> (tokio::net::TcpStream, Vec<u8>) {
    let addr = base.trim_start_matches("http://");
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    s.write_all(
        format!("GET {path} HTTP/1.1\r\nHost: x\r\nUser-Agent: TiviMate/5\r\n\r\n").as_bytes(),
    )
    .await
    .unwrap();
    let mut buf = Vec::new();
    let mut tmp = [0u8; 8192];
    loop {
        let n = s.read(&mut tmp).await.unwrap();
        assert!(n > 0, "connection closed before headers");
        buf.extend_from_slice(&tmp[..n]);
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let body = buf.split_off(i + 4);
            assert!(
                buf.starts_with(b"HTTP/1.1 200"),
                "{}",
                String::from_utf8_lossy(&buf)
            );
            return (s, body);
        }
    }
}

/// Read until `n` body bytes are available (chunked framing is stripped
/// crudely by searching for TS packets afterwards).
async fn read_more(s: &mut tokio::net::TcpStream, mut have: Vec<u8>, n: usize) -> Vec<u8> {
    let mut tmp = [0u8; 16384];
    while have.len() < n {
        let k = tokio::time::timeout(Duration::from_secs(2), s.read(&mut tmp))
            .await
            .unwrap()
            .unwrap();
        assert!(k > 0);
        have.extend_from_slice(&tmp[..k]);
    }
    have
}

/// Decode an HTTP/1.1 chunked body (the stream may be cut off mid-chunk).
fn dechunk(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        let Some(nl) = raw[i..].windows(2).position(|w| w == b"\r\n") else {
            break;
        };
        let size_line = std::str::from_utf8(&raw[i..i + nl]).unwrap();
        let size = usize::from_str_radix(size_line.split(';').next().unwrap().trim(), 16).unwrap();
        if size == 0 {
            break;
        }
        let start = i + nl + 2;
        let end = (start + size).min(raw.len());
        out.extend_from_slice(&raw[start..end]);
        i = end + 2;
    }
    out
}

/// Packet counters (bytes 4..8 of each TS packet) in a chunked live body.
fn counters(raw: &[u8]) -> Vec<u32> {
    let raw = &dechunk(raw)[..];
    let mut out = Vec::new();
    let mut i = 0;
    while i + 188 <= raw.len() {
        if raw[i] == 0x47 && raw[i + 1] == 0xff && raw[i + 2] == 0xff && raw[i + 3] == 0xff {
            out.push(u32::from_be_bytes(raw[i + 4..i + 8].try_into().unwrap()));
            i += 188;
        } else {
            i += 1;
        }
    }
    out
}

#[tokio::test]
async fn two_players_share_one_provider_connection() {
    let e = setup_shared().await;
    let (mut a, body_a) = player(&e.base, &format!("/live/{USER}/{PASS}/5.ts")).await;
    let body_a = read_more(&mut a, body_a, 20_000).await;
    // Second player on the same channel, via the other URL style.
    let (mut b, body_b) = player(&e.base, &format!("/{USER}/{PASS}/5.ts")).await;
    let body_b = read_more(&mut b, body_b, 20_000).await;

    assert_eq!(
        e.prov.live_opened_total.load(Ordering::SeqCst),
        1,
        "second player opened its own upstream"
    );
    assert_eq!(e.prov.live_open.load(Ordering::SeqCst), 1);
    assert_eq!(*e.prov.last_live_ua.lock().unwrap(), "TiviMate/5");

    // The joiner's data starts on a packet boundary and is gap-free.
    let cb = counters(&body_b);
    assert!(cb.len() > 50);
    assert!(
        cb.windows(2).all(|w| w[1] == w[0] + 1),
        "gap or duplicate in joiner stream"
    );
    let ca = counters(&body_a);
    assert!(
        ca.windows(2).all(|w| w[1] == w[0] + 1),
        "gap or duplicate in first stream"
    );
}

#[tokio::test]
async fn one_leaves_other_keeps_playing_last_leaves_closes_upstream() {
    let e = setup_shared().await;
    let (mut a, ba) = player(&e.base, &format!("/live/{USER}/{PASS}/6.ts")).await;
    let _ = read_more(&mut a, ba, 5_000).await;
    let (mut b, bb) = player(&e.base, &format!("/live/{USER}/{PASS}/6.ts")).await;
    let _ = read_more(&mut b, bb, 5_000).await;

    drop(a);
    // B still gets fresh data after A left.
    let more = read_more(&mut b, Vec::new(), 20_000).await;
    // `more` starts mid-stream (not at a chunk boundary): just check data kept flowing.
    assert!(more.len() >= 20_000);
    assert_eq!(e.prov.live_open.load(Ordering::SeqCst), 1);

    drop(b);
    assert!(
        eventually(|| e.prov.live_open.load(Ordering::SeqCst) == 0).await,
        "upstream left open"
    );
}

#[tokio::test]
async fn different_channels_use_their_own_connection() {
    let e = setup().await;
    let (mut a, ba) = player(&e.base, &format!("/live/{USER}/{PASS}/7.ts")).await;
    let _ = read_more(&mut a, ba, 2_000).await;
    let (mut b, bb) = player(&e.base, &format!("/live/{USER}/{PASS}/8.ts")).await;
    let _ = read_more(&mut b, bb, 2_000).await;
    assert_eq!(e.prov.live_open.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn stalled_player_does_not_block_the_other() {
    let e = setup_shared().await;
    // A connects and then never reads again.
    let (stalled, _) = player(&e.base, &format!("/live/{USER}/{PASS}/9.ts")).await;
    let (mut b, bb) = player(&e.base, &format!("/live/{USER}/{PASS}/9.ts")).await;
    // B keeps receiving well past what fits in A's socket buffers + lag window.
    let got = read_more(&mut b, bb, 2_000_000).await;
    assert!(counters(&got).len() > 5_000);
    drop(stalled);
}

#[tokio::test]
async fn rejoin_after_everyone_left_opens_a_new_upstream() {
    let e = setup().await;
    let (a, _) = player(&e.base, &format!("/live/{USER}/{PASS}/11.ts")).await;
    drop(a);
    assert!(eventually(|| e.prov.live_open.load(Ordering::SeqCst) == 0).await);
    let (mut b, bb) = player(&e.base, &format!("/live/{USER}/{PASS}/11.ts")).await;
    let _ = read_more(&mut b, bb, 2_000).await;
    assert_eq!(e.prov.live_opened_total.load(Ordering::SeqCst), 2);
    assert_eq!(e.prov.live_open.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn sharing_is_off_by_default() {
    let e = setup().await;
    let (mut a, ba) = player(&e.base, &format!("/live/{USER}/{PASS}/5.ts")).await;
    let _ = read_more(&mut a, ba, 2_000).await;
    let (mut b, bb) = player(&e.base, &format!("/live/{USER}/{PASS}/5.ts")).await;
    let _ = read_more(&mut b, bb, 2_000).await;
    assert_eq!(e.prov.live_opened_total.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn segment_query_token_is_passed_on() {
    let e = setup().await;
    let pl = e
        .client
        .get(format!("{}/live/{USER}/{PASS}/30.m3u8", e.base))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let line = pl
        .lines()
        .find(|l| l.contains("30_1.ts"))
        .unwrap()
        .to_string();
    assert_eq!(line, format!("/live/{USER}/{PASS}/30_1.ts?token=xyz"));
    let seg = e
        .client
        .get(format!("{}{line}", e.base))
        .send()
        .await
        .unwrap();
    assert_eq!(seg.status(), 200);
    assert_eq!(seg.text().await.unwrap(), "seg 30_1 with token");
}

/// Regression (real provider, 2026-11-29): a fast-start burst of tiny chunks
/// made a single viewer "fall behind" and get dropped after 0.5 s.
#[tokio::test]
async fn startup_burst_does_not_drop_a_slow_starting_viewer() {
    let e = setup_shared().await;
    let (mut a, ba) = player(&e.base, &format!("/live/{USER}/{PASS}/77.ts")).await;
    // Player is busy starting its decoder and doesn't read for a moment.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let got = read_more(&mut a, ba, 9_600_000).await;
    let c = counters(&got);
    assert!(c.len() > 50_000, "only {} packets", c.len());
    assert_eq!(c[0], 0, "start of stream missing");
    assert!(c.windows(2).all(|w| w[1] == w[0] + 1), "gap in stream");
}

#[tokio::test]
async fn cdn_variant_playlist_and_its_segments_go_through_the_proxy() {
    let e = setup().await;
    let pl = e
        .client
        .get(format!("{}/live/{USER}/{PASS}/20.m3u8", e.base))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let variant = pl
        .lines()
        .find(|l| l.starts_with("/resource/") && l.ends_with("/v.m3u8"))
        .unwrap()
        .to_string();
    let v = e
        .client
        .get(format!("{}{variant}", e.base))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let seg = v
        .lines()
        .find(|l| l.starts_with("/resource/"))
        .unwrap_or_else(|| panic!("segment not proxied: {v}"))
        .to_string();
    let body = e
        .client
        .get(format!("{}{seg}", e.base))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert_eq!(body, "cdn seg via localhost");
}

/// The same startup burst without sharing (the default path).
#[tokio::test]
async fn startup_burst_direct_path() {
    let e = setup().await;
    let (mut a, ba) = player(&e.base, &format!("/live/{USER}/{PASS}/77.ts")).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let got = read_more(&mut a, ba, 10_500_000).await;
    let c = counters(&got);
    assert!(c.len() > 50_000, "only {} packets", c.len());
    assert!(c.windows(2).all(|w| w[1] == w[0] + 1), "gap in stream");
}
