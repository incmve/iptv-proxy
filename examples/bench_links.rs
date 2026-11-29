//! Rough timing of the URL scan on a realistic answer size.
use std::{collections::HashMap, time::Instant};

fn main() {
    let env: HashMap<&str, &str> = HashMap::from([
        ("USER", "test"),
        ("PASSWORD", "testpassword"),
        ("HOSTNAME", "iptvproxy"),
        ("PORT", "8081"),
        (
            "M3U_URL",
            "http://ghost.example:8000/get.php?username=provuser&password=provpass",
        ),
    ]);
    let cfg = iptv_proxy::Config::from_lookup(|k| env.get(k).map(|v| v.to_string())).unwrap();
    let links = iptv_proxy::resource::Links::new(&cfg);
    // 100k items: half tmdb (kept), half provider panel images (proxied).
    let mut s = String::from("[");
    for i in 0..100_000 {
        let icon = if i % 2 == 0 {
            format!("https:\\/\\/image.tmdb.org\\/t\\/p\\/w600_and_h900_bestv2\\/{i}abcdefghij.jpg")
        } else {
            format!("http:\\/\\/78.46.72.245:8000\\/images\\/{i:032x}.jpg")
        };
        s.push_str(&format!(r#"{{"num":{i},"name":"Movie {i}","stream_id":{i},"stream_icon":"{icon}","rating":"7.1","category_id":"12","container_extension":"mkv","direct_source":""}},"#));
    }
    s.push_str("{}]");
    let t = Instant::now();
    let out = links.rewrite_all(s.as_bytes());
    println!(
        "{:.1} MB in, {:.1} MB out, {:?}",
        s.len() as f64 / 1e6,
        out.len() as f64 / 1e6,
        t.elapsed()
    );
}
