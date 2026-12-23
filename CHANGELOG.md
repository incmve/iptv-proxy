# Changelog

## 4.1.0

- Log lines show which device made the request (`client{ip=…}`), so you can see who is using a provider connection

## 4.0.1

- Security: dependencies updated; `serde_json` 1.0.157 fixes a stack overflow on deeply nested JSON from the provider (RUSTSEC-2026-0650) and two other advisories

## 4.0.0

Rewritten in Rust; replaces the Go proxy (3.x).

- Live TV, movies, series, catch-up, EPG and playlists
- Provider answers passed on unchanged (fields the Go version dropped, such as `tmdb`, now arrive)
- Everything over the VPN, including images, EPG icons and CDN links
- EPG cached and unpacked (the provider sends it gzipped)
- Pausing a movie no longer breaks playback
- Optional: shared live streams, VOD throttle
- Faster parallel requests; no playlist download at startup
