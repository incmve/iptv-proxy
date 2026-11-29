//! A paused movie must survive the pause (real-world report, 2026-11-29:
//! a 30 s read timeout also ran while the player was paused and cut the
//! movie off after resume).
mod common;
use std::time::Duration;

use common::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[tokio::test]
async fn movie_survives_pause_longer_than_read_timeout() {
    // Read timeout 1 s, pause 3 s.
    let e = setup_with(&[("READ_IDLE_TIMEOUT", "1")]).await;
    let addr = e.base.trim_start_matches("http://").to_string();
    let mut s = tokio::net::TcpStream::connect(&addr).await.unwrap();
    s.write_all(format!("GET /movie/{USER}/{PASS}/big.mkv HTTP/1.1\r\nHost: x\r\n\r\n").as_bytes())
        .await
        .unwrap();

    let mut buf = vec![0u8; 65536];
    let mut got = 0usize;
    while got < 5_000_000 {
        let n = s.read(&mut buf).await.unwrap();
        assert!(n > 0);
        got += n;
    }
    // Pause.
    tokio::time::sleep(Duration::from_secs(3)).await;
    // Resume: the rest of the movie must arrive.
    while got < 100 * 1024 * 1024 {
        let n = tokio::time::timeout(Duration::from_secs(5), s.read(&mut buf))
            .await
            .unwrap()
            .unwrap();
        assert!(n > 0, "movie cut off after the pause at {got} bytes");
        got += n;
    }
}
