# Changelog

## 0.1.0

First Rust version, replaces the Go proxy.

- Live TV, movies, series, catch-up, EPG and playlists
- Provider answers passed on unchanged (fields the Go version dropped, such as `tmdb`, now arrive)
- Everything over the VPN, including images, EPG icons and CDN links
- EPG cached and unpacked (the provider sends it gzipped)
- Pausing a movie no longer breaks playback
- Optional: shared live streams, VOD throttle
- Faster parallel requests; no playlist download at startup
