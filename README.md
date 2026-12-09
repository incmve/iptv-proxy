# iptv-proxy

> **Independent project.** This repository started as a fork of
> [pierre-emmanuelJ/iptv-proxy](https://github.com/pierre-emmanuelJ/iptv-proxy)
> (Go). Since 4.0 it is a separate project, rewritten from scratch in Rust,
> and shares no code with the original. The old Go version is on the `go` branch.

Proxy for an Xtream Codes IPTV provider. Apps (TiviMate, Jellyfin, M3Usort)
connect to the proxy; the proxy connects to the provider through Gluetun, so
the provider only ever sees the VPN address.

- Same URLs and settings as the Go version: a drop-in replacement.
- Provider answers are passed on unchanged; only addresses and credentials are
  swapped for the proxy's.
- Every link in those answers (images, EPG icons, CDN, keys) points back at
  the proxy, so apps never contact the provider directly.

## Run

```bash
cp .env.example .env   # fill it in
docker compose up -d
```

Image: `incmve/iptv-proxy:latest` (or a fixed version, e.g. `:4.0.0`).
The old Go version is on the `go` branch.

## Settings

Required, in `.env`: `M3U_URL`, `PROXY_USER`, `PROXY_PASSWORD`,
`ADVERTISED_HOST` (IP apps use to reach the proxy).

Optional:

| Setting | Default | What |
|---|---|---|
| `SHARE_LIVE_STREAMS` | `false` | Same live channel on two devices = one provider connection |
| `SAFE_HOSTS` | empty | Domains apps may load directly; empty = everything over the VPN |
| `XMLTV_CACHE_MINUTES` | `60` | EPG cache, `0` = off |
| `M3U_CACHE_EXPIRATION` | `1` | Playlist cache in hours, `0` = off |
| `VOD_THROTTLE_KBPS` | `0` | Max speed per movie, `0` = off |
| `READ_IDLE_TIMEOUT` | `30` | Seconds before giving up on a silent provider (not for movies) |
| `LOG_LEVEL` | `info` | `error`, `warn`, `info`, `debug` |

## Limits

- Only traffic that goes through the proxy is covered. An app with its own
  EPG source or the provider login entered directly bypasses it.
- The provider's connection limit applies as usual; the proxy frees a
  connection as soon as an app stops.

## Versions

Set the version in `Cargo.toml`, add it to `CHANGELOG.md`, push to `main`:
CI builds `latest` and the version, and creates the tag and release.
The `beta` branch builds `:beta`.

## License

GPL-3.0-or-later.
