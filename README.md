# iptv-proxy (Rust)

> **Work in progress.** This branch is a from-scratch rewrite in Rust.
> The working Go version is on `master` / `beta`.

Reverse proxy for an Xtream Codes IPTV provider. Players, Jellyfin and M3Usort
talk to the proxy with the proxy's own credentials; the proxy talks to the
provider (through Gluetun) with the real ones.

Design, decisions and milestones: [docs/DESIGN.md](docs/DESIGN.md).

## Status

All features are built and tested against a fake Xtream provider. Next: the
side-by-side test against the real provider (milestone 7).

| Feature | State |
|---|---|
| `/health`, Docker healthcheck | done |
| VOD: `/movie/…`, `/series/…` (Range, HEAD) | done |
| `player_api.php` pass-through (all fields reach the client) | done |
| Live TS, HLS (302 and 200), `/hls`, `/hlsr`, `/play` | done |
| Shared live streams (one provider connection per channel) | done, off by default |
| `get.php`, `/iptv.m3u`, `xmltv.php` (streamed, cached) | done |
| Catch-up (path + query style) | done |
| VOD throttle (optional) | done |
| Everything over the VPN, incl. images, EPG icons, CDN, keys (`SAFE_HOSTS` optional) | done |
| Connection limit | left to the provider; slots released at once (tested) |

## Run

```bash
cp .env.example .env   # fill in M3U_URL, PROXY_USER, PROXY_PASSWORD, VPN_*
docker compose up -d
```

The compose file runs the Go proxy on 8080 and this one on 8081, side by side,
both behind Gluetun.

## Configuration

Required (from `.env`, see [.env.example](.env.example)): `M3U_URL`, `USER`,
`PASSWORD`, `ADVERTISED_HOST` (IP or name players use; the Go name `HOSTNAME`
still works), `PORT`.

Optional, set in `docker-compose.yml` (`SHARE_LIVE_STREAMS` also via `.env`):

| Setting | Default | What |
|---|---|---|
| `SHARE_LIVE_STREAMS` | `false` | Same live channel on two devices = one provider connection; set `true` in `.env` |
| `SAFE_HOSTS` | empty | Domains players may load directly; empty = everything over the VPN |
| `XMLTV_CACHE_MINUTES` | `60` | EPG cache, 0 = off |
| `M3U_CACHE_EXPIRATION` | `1` | get.php cache in hours, 0 = off |
| `CACHE_DIR` | temp dir | Where the cache lives |
| `VOD_THROTTLE_KBPS` | `0` | Max speed per movie, 0 = off |
| `READ_IDLE_TIMEOUT` | `30` | Seconds before giving up on API/EPG/live answers |
| `PROVIDER_USER_AGENT` | `iptv-proxy` | User-Agent for API calls |
| `ADVERTISED_PORT` | `PORT` | Port written into links |
| `HTTPS` | `false` | Write https:// links |
| `M3U_FILE_NAME` | `iptv.m3u` | Name of the playlist endpoint |
| `LOG_LEVEL` | `info` | error, warn, info, debug |

## Commands

```
iptv-proxy serve        # default
iptv-proxy healthcheck  # exit 0 if /health answers (used by the image)
iptv-proxy version
```

## Development

```bash
cargo test
cargo clippy --all-targets -- -D warnings
```

## License

GPL-3.0-or-later, like the original project.
