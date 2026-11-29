# iptv-proxy (Rust) — design

A from-scratch Rust rewrite of the Go `iptv-proxy` fork (`master`/`beta`).
Same job, same URLs, fewer bugs. [tuliprox](https://github.com/euzu/tuliprox)
(MIT) is used as a reference for proven approaches; no Go code is translated.

## Clients

| Client | Uses |
|---|---|
| M3Usort | `player_api.php` (catalog, `get_vod_info`, `get_series_info`) |
| Jellyfin | `.strm` files → `/movie/…` and `/series/…` (needs Range for seeking) |
| TiviMate and other apps | Xtream login, live, EPG, catch-up, VOD, series |

## Compatibility contract (must not break)

- Same environment variables as the Go version (`M3U_URL`, `PORT`, `HOSTNAME`
  (preferred: `ADVERTISED_HOST`; Docker's automatic container-id `HOSTNAME`
  is refused),
  `ADVERTISED_PORT`, `HTTPS`, `USER`, `PASSWORD`, `XTREAM_*`,
  `M3U_CACHE_EXPIRATION`, `M3U_FILE_NAME`). Go-only variables are ignored with
  a warning.
- Same stream URLs, with the proxy credentials in the path, so existing `.strm`
  files and app logins keep working:
  `/live/u/p/{id}`, `/u/p/{id}`, `/movie/u/p/{id}`, `/series/u/p/{id}`,
  `/timeshift/u/p/{duration}/{start}/{id}`, `/play/{token}/{type}`,
  `/hls/{token}/{chunk}`, `/hlsr/{token}/u/p/{channel}/{hash}/{chunk}`.
- Same API endpoints: `/player_api.php` (GET+POST), `/get.php` (GET+POST),
  `/xmltv.php`, `/{M3U_FILE_NAME}`, `/health`.

## Decisions

1. **`player_api.php` is passed through as-is.** The Go version decoded answers
   into fixed structs and re-encoded them, which dropped every field it didn't
   know (TMDB IDs for series and lists). Only the login answer (no `action`) is
   rewritten so `server_info`/`user_info` point at the proxy. Provider URLs and
   credentials inside any text answer (JSON `direct_source`, m3u, m3u8) are
   rewritten to the proxy's.
2. **No global lock.** The Go version serialised every provider API call behind
   one mutex: a big `get_vod_streams` or EPG download froze all other clients.
3. **Header blacklist, not "copy everything"** (as tuliprox `header_policy.rs`).
   Never forwarded: hop-by-hop headers, `authorization`, `cookie`,
   `set-cookie`, `host`, proxy headers. Never sent to the provider:
   `x-forwarded-*`, `x-real-ip`, `forwarded`. Everything else passes (Range,
   User-Agent, Content-Range, …).
4. **Retry only while opening a stream** (tuliprox defaults: 3 attempts, 250 ms,
   ×1.5, honour `Retry-After`, max 5 s). Once bytes flow, a drop ends the
   response and the player reconnects.
5. **Timeouts:** 10 s connect, no total timeout (it would cut live streams
   and movies). A 30 s read-idle timeout (`READ_IDLE_TIMEOUT`) only on answers
   the proxy reads itself at full speed (API, playlists, EPG, shared live).
   **Not** on movies, series, catch-up and segments: there the timer also ran
   while the player was paused and cut the movie off after a pause longer
   than 30 s (found in testing, `tests/pause.rs`). A dead provider shows up
   as a stall to the player, which reconnects itself; TCP keepalive (60 s)
   cleans up a provider that vanished during a pause.
6. **Provider User-Agent:** fixed (`PROVIDER_USER_AGENT`, default `iptv-proxy`)
   for the proxy's own API calls; streams forward the player's User-Agent.
7. **Unknown `player_api` actions are passed through**, not answered with the
   login (Go bug).
8. **HLS:** a `.m3u8` answered with 200 is relayed with its body (Go only
   handled 302 and sent an empty body otherwise). Redirect hosts per channel
   are kept with an expiry instead of a map that grows forever.
9. **EPG and get.php are streamed**, never loaded whole into memory; cached on
   disk for `M3U_CACHE_EXPIRATION` hours.
10. **Catch-up: both URL styles** — path (`/timeshift/…`) and query
    (`/timeshift.php`, `/streaming/timeshift.php`, GET+POST), as tuliprox does.
11. **No playlist download at startup.** The Go version parsed the whole
    `m3u_plus` list (5 retries) on every start, even in Xtream mode.
12. **Logs never contain credentials** (provider user/password, proxy password).
    Values shorter than 3 characters are not redacted.
   Logs are plain text (no colour codes) when not on a terminal.
13. **Everything over the VPN, no exceptions.** Every URL in an answer
    (player_api JSON, get.php, xmltv, m3u8 lines and `URI="..."` attributes)
    that is not the proxy itself or a provider stream URL is replaced by `/resource/<sig>/<token>/<name>`, which
    the proxy fetches over the VPN: provider panel images, EPG icons, CDN
    segments and playlists, HLS keys, direct links. `token` is the URL with the
    provider credentials replaced by placeholders (so a client can't read them);
    `sig` is an HMAC with the proxy password, so the proxy only fetches links
    it made (no open proxy into the LAN). `SAFE_HOSTS` can exempt domains (and
    their subdomains); default: none. Scan speed: ~0.25 s for 22 MB / 100k
    URLs.
14. **Health:** `/health` never touches the provider. The image has no shell;
    `iptv-proxy healthcheck` does the Docker check.

## Connection limit (provider allows 2)

**The proxy does not decide who may watch.** The provider enforces its own
limit (it refuses or drops a connection); a second set of rules in the proxy
could only disagree with it. The proxy's job is to never waste a slot:

- When a player disconnects, the provider connection closes immediately
  (tested in `tests/disconnect.rs`: two players, each hangs up, the upstream
  count goes 2 → 1 → 0 within milliseconds).
- No parallel or speculative upstream requests; open-retries are sequential
  and only on 5xx/connect errors, so a provider "limit reached" answer (4xx)
  is passed straight to the player.
- The provider's answer (status and body) reaches the player unchanged, so the
  player shows the provider's own message.
- `player_api.php`, `xmltv.php` and `get.php` are not streams. To verify on the
  real provider: `active_cons` in the login answer while M3Usort runs its
  catalog job should stay 0.

## Dropped from the Go version

- M3U-file mode (per-track routes) — only Xtream providers are used.
- `CUSTOM_ENDPOINT`, `CUSTOM_ID`, `XTREAM_API_GET`.
- Live buffering (`BUFFER_*`) — off in production; revisit only if live
  streams stutter.

## Out of scope (tuliprox has it, we don't need it)

Multiple accounts/failover, users and roles, web UI, mapping DSL, DVR, plugins,
shared HLS segment cache, HDHomeRun.

## Shared live streams

**Off by default**; `SHARE_LIVE_STREAMS=true` (in `.env`) turns it on. When
on, two players on the same live channel share one provider connection, so
the second one doesn't use the second provider slot. When off, live channels
are relayed directly, like movies.

- **MPEG-TS live only** (`/live/…/{id}.ts`, `/{u}/{p}/{id}`). Not HLS (needs a
  segment cache), not VOD/catch-up (every player is at its own position).
- Key: the live stream id. The first player opens the upstream; later players
  attach to it. The first player's User-Agent is used upstream; joiners get the
  stored response headers.
- **Join:** a joiner starts from a small ring buffer, aligned to a TS packet
  boundary (188 bytes, sync byte 0x47). tuliprox additionally aligns to the
  newest keyframe ~3 s back (`shared_burst_secs`, `shared_burst_buffer_mb` 12);
  start without it and add it if joining shows a second of artefacts.
- **Slow player:** must never stall the others. A player that falls too far
  behind the buffer is dropped (it reconnects and joins again).
- **Leave:** the upstream closes as soon as the last player leaves (same
  guarantee as `tests/disconnect.rs`, so no slot is held for nobody).
- **Upstream ends:** all players' responses end; each player reconnects.
- Tests: two players get identical bytes from one upstream connection; one
  leaving keeps the other playing; last one leaving closes the upstream; a
  stalled player doesn't block the other.

## Milestones

- [x] **1. Skeleton + VOD:** config, `/health` + `healthcheck`, `/movie` and
      `/series` (GET+HEAD, Range), header policy, open-retry, redaction,
      Docker image, CI, slot-release test.
- [x] **2. `player_api.php`:** pass-through for all actions (GET+POST), login
      rewrite, streaming URL/credential rewrite (also PHP-escaped `\/`).
- [x] **3. Live + HLS:** `/live`, `/{u}/{p}/{id}`, `/play`, `/hls`, `/hlsr`,
      m3u8 rewrite, the 200 fix, query tokens passed on.
- [x] **4. Shared live streams** (MPEG-TS), see above. Off by default, `SHARE_LIVE_STREAMS=true`.
- [x] **5. EPG + playlists:** streamed `xmltv.php`, `get.php`,
      `/{M3U_FILE_NAME}`, disk cache with tee (one download per key).
- [x] **6. Catch-up:** path and query styles.
- [ ] **7. Side-by-side test** on port 8081 behind Gluetun: compare JSON answers
      with the Go proxy, add as a second playlist in TiviMate, then switch.
- [x] **8. VOD throttle** (optional, off by default): `VOD_THROTTLE_KBPS`.

## Known limits

- `/resource` links are absolute (`http://ADVERTISED_HOST:ADVERTISED_PORT/...`) in
  JSON, playlists and EPG, so players must be able to reach `ADVERTISED_HOST`.
  Use the proxy's IP if unsure.
- Changing the proxy password invalidates `/resource` links in lists the
  player has cached; a list refresh fixes it.
- Only answers that go through the proxy are covered. An EPG or logo source
  configured separately in an app (not via the proxy) is not.
- A cached playlist/EPG download is shared: requests that arrive while the
  first one downloads wait for it to finish.
- On stop, open streams get 5 seconds, then the process exits.
- A paused movie keeps its provider connection open (one of the provider's
  slots) for the whole pause, as with the Go version. If the provider closes
  it meanwhile, the player has to reconnect on resume.
- A shared live channel can't wait for a paused viewer: after ~32 MB of lag
  (~30 s HD) the viewer is dropped and reconnects at the live point.

Dropped: proxy-side connection limiting (the provider enforces its limit).
