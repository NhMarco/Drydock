# Drydock Proxy

A small, hardened reverse proxy that sits between the Drydock app and the upstream data providers.

## Providers

The gamelist, the per-app Lua and the depot packages all come from **providers**, selected by one
ordered list in `PROVIDER_SOURCES`. Order is priority: the first provider wins on shared App IDs and
is tried first; the others fill what it is missing, so one being down does not take the proxy with it.

| Provider | Credential | Notes |
| --- | --- | --- |
| `ryu` | `RYU_AUTH_CODE` | **The default.** Uses the reseller API at `generator.ryuu.lol` for Lua and packages. Known app types such as DLC and Demo appear as catalog tags. |
| `depotbox` | `DEPOTBOX_API_KEY` | `depotbox.lol` builds Lua and packages on demand. Its catalog omits build dates. |
| `steamtools` | `STEAMTOOLS_API_KEY` | `api.steamtools.app` enforces per-minute and daily quotas. Its catalog includes apps even when a package is unavailable. |

DepotBox has five minutes for Lua (`DEPOTBOX_LUA_TIMEOUT_MS`) and fifteen minutes for packages
(`DEPOTBOX_PACKAGE_TIMEOUT_MS`). An explicit `DEPOT_PACKAGE_TIMEOUT_MS` still applies to every
provider unless overridden for DepotBox. Other providers default to five minutes for packages.
Allow enough time at the reverse proxy for sequential fallback, up to 25 minutes plus transfer time
with all three providers enabled at their defaults.

In Nginx Proxy Manager, add the following directive in **Advanced** for the Drydock proxy host.
It allows the upstream to wait for a generated response without changing other hosts. A shorter
timeout on another gateway in front of this host can still end the request early.

```nginx
proxy_read_timeout 30m;
```

`GET /v1/sources/:appid` includes `retry_after_seconds` during a provider cooldown and
`catalog_stale: true` if its last refresh failed. A stale listing may no longer reflect availability.
Both fields are optional for compatibility with existing clients.

`PROVIDER_SOURCES` defaults to `ryu` alone. A provider that is not listed is fully off and is never
contacted — and **its credential is not required to boot**, so running Ryu-only needs no SteamTools
or DepotBox key. Enable more by listing them, e.g. `PROVIDER_SOURCES=ryu,depotbox,steamtools`.

A provider that answers `429` is skipped for Lua and depot requests until its limit resets, a
depot package is only cached once it is a real ZIP archive (an HTML or JSON answer moves on to the
next provider), and provider credentials are never forwarded when an upstream redirects to another
host. When a provider without tags (DepotBox) wins an App ID, the tags another provider had are kept.

### Choosing a provider in the app

The app lets the user pick the provider for "Add to Steam" and for a download in the app. It asks
`GET /v1/sources/:appid` which providers list the game and how current their unlock is (Ryu dates its
unlocks; DepotBox builds on request; SteamTools lists every Steam app, so it cannot say), then asks
`/v1/depot/package/:appid?source=<name>` or `/v1/lua/:appid?source=<name>`: only that provider is
asked, and its answer is cached apart from the automatic one. A name that is not in
`PROVIDER_SOURCES` is refused with `400`.

**Hubcap Manifest is not a proxy provider.** Its downloads are capped per day and per key, so users
bring their own key in the app's settings, and the app talks to `hubcapmanifest.com` directly.

The desktop app fetches the Steam Service directly from public releases and maintains local
preferences in the Steam folder. The legacy service routes, Denuvo fixes, repacks list and
Ubisoft magicfiles use a GitHub repository (`GITHUB_OWNER`/`GITHUB_REPO`). Those endpoints
need `GITHUB_TOKEN` for private repositories. With no token the proxy logs a warning at boot.

**Fixes only for games that run from Steam alone.** A game that starts through a third-party launcher
needs more than a fix carries, so `FIX_BLOCKED_LAUNCHERS` (default `ea,ubisoft,rockstar`; `none`
turns it off) holds those fixes back. What a game needs is read from its Steam store page — the
publisher and the third-party account notice — once a week per game and kept in
`DATA_DIR/fix-launchers.json`. A game is held back until its page has been read, so a launcher game
never slips through while Steam is slow.

**Downloading a cracked build.** A fix Lua pins the build it is made for (`setManifestid`). Steam
fetches those manifests itself; the app's own downloader needs them in hand. Put the build's
`{depot}_{gid}.manifest` files into the fix folder beside the Lua, and the app downloads exactly that
build. Without them it can only do so while the game is still on that build (today's depot package
then carries the same manifests).

Why the proxy exists:

- **No upstream API key ever ships in the app.** They live only in the proxy's environment.
- **The gamelist (~35 MB, ~246k apps) is fetched once per hour**, compacted to
  `{ appid, name, tags }` (optionally filtering NSFW entries when `FILTER_NSFW=true`, `tag:` prefixes stripped), gzipped, and
  served to every client from cache — clients never hit the upstream gamelist endpoint.
- **Requests are HMAC-signed**, so a random script without the app's embedded secret is
  rejected, and a leaked secret can be revoked by rotation.
- **The per-app fixes are pulled from GitHub by the proxy** (via the GitHub **Contents API**,
  matching `crates/drydock-core/src/mfb.rs`), so clients fetch them from the proxy instead of GitHub
  and the app no longer needs an embedded GitHub token. File bytes are streamed straight through
  (so 100 MB fix zip parts are never buffered); the proxy advertises each file's git-blob sha and
  the client verifies it.

- **Per-app "repacks" are a hand-maintained list, not files.** `Files/repacks.json` in the MFB
  repo maps each App ID to one or more external download sources
  (`{ "<appid>": [{ "repacker": "FitGirl", "link": "https://…" }] }`). The proxy validates it
  (numeric App IDs, http(s) links only), normalizes it to a stable array, and caches it. The client
  shows these in a Repacks tab and opens the chosen link in the user's browser — non-http(s) links
  are dropped on both sides so a bad entry can never open a dangerous URI.

## Endpoints

All responses are JSON unless noted. Protected endpoints require the HMAC headers below.

| Method | Path             | Auth | Notes |
|--------|------------------|------|-------|
| GET    | `/v1/health`            | no   | Liveness + whether the gamelist is loaded. |
| GET    | `/v1/gamelist`          | yes  | gzip body of `{ "games": [{ "appid", "name", "tags" }] }`. Send `If-None-Match` with the last `ETag` to get `304`. |
| GET    | `/v1/app-schema/:appid` | yes  | The app's achievement schema as a gbe_fork `achievements.json` array (icons as full CDN URLs), for the emulator-template generator. Needs `STEAM_WEB_API_KEY`; returns `[]` when unset or the app has none. |
| GET    | `/v1/denuvo-fixes`      | yes  | `{ "fixes": [{ "appid", "lua": {name,sha,size}, "zip_parts": [{name,sha,size}] }], "manifests": [{name,sha,size}] }` — GitHub build-locked fixes, only for games that run from Steam alone (see below), and the `{depot}_{gid}.manifest` files of the builds they pin. |
| GET    | `/v1/denuvo-fixes/file/:name` | yes | Raw bytes of one fix file (`{appid}.lua`, `{appid}.zip`, `{appid}.zip.NNN`, `{depot}_{gid}.manifest`), streamed from GitHub. |
| GET    | `/v1/lua/:appid`        | yes  | The app's unlock Lua from the first provider that has one. 30 requests/min per client (`LUA_RATE_MAX`). |
| GET    | `/v1/service/manifest`, `/v1/service/file/:name` | yes | Steam Service (OST) payload from GitHub. |
| GET    | `/v1/repacks`           | yes  | `{ "repacks": [{ "appid", "sources": [{ "repacker", "link" }] }] }`. External http(s) download links; no file bytes. |
| GET    | `/v1/depot/package/:appid` | yes | `application/zip` of the app's depot `.manifest` files plus the depot keys (an `<appid>.lua` with keyed `addappid` lines, from every provider). Streamed. Depot responses expire after at most five minutes and are never served stale. `X-Depot-Source` names the upstream that served it, `X-Cache` is `MISS`/`HIT`. `?source=<name>` asks only that provider. |
| GET    | `/v1/sources/:appid`    | yes  | `{ "sources": [{ "name", "listed", "updated" }] }` in `PROVIDER_SOURCES` order: whether each provider lists the app (`null` when it cannot say) and, where it dates its unlocks, when it last updated this one (Unix seconds). |

`/v1/depot/package/:appid` relays the per-app depot package Drydock uses to download real game files
itself (manifest + depot key → Steam CDN). It draws from one or more upstreams — **Ryu**
(`secure_download`), **DepotBox** (`direct-download`) or **SteamTools** (`manifest`) — each
returning a manifests+keys ZIP. The enabled set and try order come from **`PROVIDER_SOURCES`** (comma-separated,
first valid ZIP wins; unknown names ignored; `DEPOT_PACKAGE_SOURCES` is the legacy fallback). It
defaults to `ryu`; set it to `ryu,depotbox,steamtools` to use all three. Depot keys are read from the bundled `.lua`
(`addappid(<depotid>, 0|1, "<hexkey>")`) or `.key` file. Ryu needs `RYU_AUTH_CODE` (its reseller auth
code, sent as a query parameter); DepotBox/SteamTools use their existing `DEPOTBOX_API_KEY` /
`STEAMTOOLS_API_KEY`.

### Lua cleaning

Every provider decorates its Luas differently — banners, links to its site or Discord, timestamps,
commented-out `setManifestid` lines. The proxy strips all comments from the Lua it serves, whether
from `/v1/lua/:appid` or inside a depot package, drops the lines left empty, and puts its own two-line
header on top (`-- Drydock unlock | App <appid>` and the repository link; `src/luaClean.ts`). The code
itself is untouched: comments are found by a small Lua lexer, so `--` inside a string stays. Keyless
depot lines are still dropped first (`src/luaSanitize.ts`), since that check reads the commented-out
pins. In a package only the `.lua` entry is rewritten; manifests and everything else keep their exact
bytes, and an archive the rewriter does not fully understand (ZIP64, encrypted) is served unchanged.
The result is deterministic and cleaning it twice changes nothing, so packages cached before the
cleaning existed are cleaned as they are served until they are replaced. Denuvo fix files are never
touched: the client verifies them by hash.

`/v1/gamelist` sets `Content-Encoding: gzip` and returns the compressed bytes directly, plus
`ETag`, `X-Gamelist-Count`, and `X-Gamelist-Updated` (Unix seconds). Fix file responses set
`X-Content-Git-Sha` so the client can verify against the manifest.

## Authentication (HMAC)

Every protected request must carry three headers:

| Header              | Value |
|---------------------|-------|
| `X-Drydock-Timestamp` | Unix seconds when the request was signed. |
| `X-Drydock-Nonce`     | Unique random token per request (`[A-Za-z0-9_-]{16,64}`). |
| `X-Drydock-Signature` | Base64 `HMAC-SHA256(secret, signingString)`. |

The **signing string** is exactly these four parts joined by `\n` (LF), no trailing newline:

```
METHOD \n PATH_AND_QUERY \n TIMESTAMP \n NONCE
```

- `METHOD` — upper-case (`GET`).
- `PATH_AND_QUERY` — the request target as sent, e.g. `/v1/lua/730` (include `?query` if present).
- `TIMESTAMP` / `NONCE` — identical to the header values.

The proxy rejects the request (`401`) if the signature is invalid, the timestamp is outside
`HMAC_WINDOW_SECONDS` (default ±300 s), or the nonce was already used (replay). A client whose clock
is further off takes the proxy's time from the `Date` header of its answers and signs with that.

### Known-answer test vector

Use this to confirm any implementation (the TS verifier, the C# client) produces identical
bytes:

```
secret         = test-secret
method         = GET
pathAndQuery   = /v1/lua/730
timestamp      = 1700000000
nonce          = abc123def4567890
signingString  = "GET\n/v1/lua/730\n1700000000\nabc123def4567890"
signature      = l+/pk0jM9UXgbgGYkAfnE+IS3yJ51BvqxMv8MMoY5cs=
```

Reference implementation and a live tester: [`scripts/sign.mjs`](scripts/sign.mjs).

```bash
DRYDOCK_HMAC_SECRET=yoursecret node scripts/sign.mjs GET /v1/lua/730 http://localhost:8080 --send
```

## Discord login

The HMAC secret ships inside every app build, so anyone can read it out and sign requests as if they
were the app. The Discord login ties requests to a person instead: the app signs in once through the
browser, the proxy issues a session token signed with `SESSION_SECRET` (which never leaves the
server), and every request carries it as `Authorization: Bearer …` next to the HMAC signature.
Limits then count per account, and an account can be refused with `BANNED_DISCORD_IDS`.

Only scope `identify` is requested — the Discord ID and name, no password, no server membership.
There is no bot. Set up an application at https://discord.com/developers, add the redirect
`https://<proxy>/v1/auth/discord/callback`, and set `DISCORD_CLIENT_ID`, `DISCORD_CLIENT_SECRET`,
`DISCORD_REDIRECT_URI` and `SESSION_SECRET`.

| Method | Path | Auth | Description |
| --- | --- | --- | --- |
| GET | `/v1/auth/session` | HMAC | `{ login: { available, required }, user }` — what the app shows. |
| GET | `/v1/auth/discord/login?port=&state=` | none (browser) | Starts the login and redirects to Discord. |
| GET | `/v1/auth/discord/callback` | none (Discord) | Issues the session and sends the browser back to `127.0.0.1:<port>` with a one-time ticket. |
| GET | `/v1/auth/discord/redeem?ticket=&state=` | HMAC | The session token, once, for the state the app made up. |

The session token never goes through the browser: the browser only carries a two-minute, one-time
ticket to the app's own loopback port, and the ticket is worthless without the random `state` the
app chose. `REQUIRE_LOGIN` stays off until the app builds with the login are out; switched on, a
request without a valid session gets `401 {"error":"login_required"}` and the app asks to sign in.

## Configuration

Copy `.env.example` to `.env`. What you must set depends on which providers you enable:

- **Always:** `DRYDOCK_HMAC_SECRET` — the shared signing secret, also entered in the Drydock client.
- **Per active provider:** its credential from the table above. With the default
  `PROVIDER_SOURCES=ryu` that is `RYU_AUTH_CODE` and nothing else.
- **For the GitHub-hosted payloads:** `GITHUB_TOKEN`, a read-only PAT, when that repository is
  private. Optional — the proxy boots without it and warns.

Everything else has a documented default. All variables are listed in `.env.example` and validated
at boot (`src/config.ts`), which fails fast on a missing credential for an *enabled* provider.

Generate a secret:

```bash
openssl rand -hex 32
```

## Run

### Docker (recommended)

```bash
cp .env.example .env      # then edit .env
docker compose up -d --build
docker compose logs -f
```

The gamelist cache is stored in the `gamelist-data` volume, so restarts serve data
immediately. Put the container behind a TLS reverse proxy — see `Caddyfile.example`. Keep the
Node service off the public internet (the compose file binds it to `127.0.0.1`).

### Local (Node 24+)

```bash
npm install
cp .env.example .env      # then edit .env
npm run dev               # watch mode
# or
npm run build && npm start
```

For quick local testing without signing, set `REQUIRE_AUTH=false` in `.env` (never in
production).

## Rotating secrets

`DRYDOCK_HMAC_SECRET` accepts a comma-separated list. To roll out a new secret without breaking
already-published app builds, set both old and new (`old,new`), ship the new app build, then
drop the old value on the next deploy. The same applies to the upstream key: change
`STEAMTOOLS_API_KEY` and restart — no client change needed.
