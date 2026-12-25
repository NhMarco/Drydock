// Central, validated configuration for the Drydock proxy. Everything is read from the
// environment so no secret is ever committed. Missing required values fail fast at boot.

import { resolve } from "node:path";
import { parseBlockedLaunchers, type Launcher } from "./launcherCheck.js";

function required(name: string): string {
  const value = process.env[name]?.trim();
  if (!value) throw new Error(`Missing required environment variable: ${name}`);
  return value;
}

function optional(name: string, fallback: string): string {
  const value = process.env[name]?.trim();
  return value && value.length > 0 ? value : fallback;
}

const PLACEHOLDER_PATTERN = /^(your_|replace_with|stpriv_your|github_pat_your)/i;

function integer(name: string, fallback: number, min = 0, max = Number.MAX_SAFE_INTEGER): number {
  const raw = process.env[name]?.trim();
  if (!raw) return fallback;
  if (!/^\d+$/.test(raw)) throw new Error(`Invalid integer for ${name}: ${raw}`);
  const parsed = Number.parseInt(raw, 10);
  if (!Number.isSafeInteger(parsed) || parsed < min || parsed > max) {
    throw new Error(`Invalid integer for ${name}: ${raw}`);
  }
  return parsed;
}

function boolean(name: string, fallback: boolean): boolean {
  const raw = process.env[name]?.trim().toLowerCase();
  if (raw === undefined || raw === "") return fallback;
  if (["1", "true", "yes"].includes(raw)) return true;
  if (["0", "false", "no"].includes(raw)) return false;
  throw new Error(`Invalid boolean for ${name}: ${raw}`);
}

// Which reverse proxies in front of this one to believe about the client's address. The default
// trusts addresses on private networks only — Nginx Proxy Manager reaches this container over Docker's
// network — so the client address is the first public one counted from the right of
// `X-Forwarded-For`: the one the proxy in front added itself. `true` believes every hop, i.e. the
// left-most address, which any client can make up, so the per-IP limits could be dodged with a new
// made-up address per request. (A hop count is no use: Fastify 5 treats it as "trust nobody", which
// would put every user behind the one address of the proxy in front.)
function trustProxySetting(name: string, fallback: string): boolean | string {
  const raw = process.env[name]?.trim();
  if (raw === undefined || raw === "") return fallback;
  const lowered = raw.toLowerCase();
  if (["1", "true", "yes"].includes(lowered)) return true;
  if (["0", "false", "no"].includes(lowered)) return false;
  // Addresses, CIDR ranges or proxy-addr's names (loopback, linklocal, uniquelocal), comma-separated.
  if (!/^[0-9a-z.:/,\s]+$/i.test(raw)) throw new Error(`Invalid value for ${name}: ${raw}`);
  return raw;
}

/** Comma-separated values, trimmed, empties dropped. */
function list(name: string): string[] {
  return (process.env[name] ?? "")
    .split(",")
    .map((value) => value.trim())
    .filter((value) => value.length > 0);
}

// The upstreams the depot-package route can draw from. Order in `DEPOT_PACKAGE_SOURCES` is the
// try order; listing a name enables it, omitting it disables it.
export const DEPOT_PACKAGE_SOURCE_NAMES = ["ryu", "depotbox", "steamtools"] as const;
export type DepotPackageSourceName = (typeof DEPOT_PACKAGE_SOURCE_NAMES)[number];

// Parses the ordered, comma-separated source list, keeping only known names and dropping duplicates
// so a stray/typo'd entry can never break startup. Falls back to `fallback` when nothing valid is set.
function depotSourceList(name: string, fallback: DepotPackageSourceName[]): DepotPackageSourceName[] {
  const raw = process.env[name]?.trim();
  if (!raw) return fallback;
  const seen = new Set<DepotPackageSourceName>();
  for (const part of raw.split(",").map((value) => value.trim().toLowerCase())) {
    if ((DEPOT_PACKAGE_SOURCE_NAMES as readonly string[]).includes(part)) {
      seen.add(part as DepotPackageSourceName);
    }
  }
  return seen.size > 0 ? [...seen] : fallback;
}

// One or more HMAC secrets (comma-separated) so a new secret can be rolled out
// while old app builds still validate against the previous one.
function secretList(name: string): string[] {
  const secrets = required(name)
    .split(",")
    .map((value) => value.trim())
    .filter((value) => value.length > 0);
  if (secrets.length === 0) throw new Error(`No usable secrets found in ${name}`);
  if (secrets.some((secret) => PLACEHOLDER_PATTERN.test(secret))) {
    throw new Error(`${name} still holds the placeholder from .env.example`);
  }
  return secrets;
}

export interface Config {
  host: string;
  port: number;
  trustProxy: boolean | string;
  requireAuth: boolean;

  // Discord login (see discordAuth.ts). The HMAC secret ships inside every app and can be read out of
  // it; a login ties every request to a Discord account instead, which can be limited and banned.
  // Off while `discordClientId` is empty.
  discordClientId: string;
  discordClientSecret: string;
  /** Where Discord sends the user back: this proxy's `/v1/auth/discord/callback`, public URL. */
  discordRedirectUri: string;
  discordApiBase: string;
  /** Keys that sign the session tokens (comma-separated, first signs, all verify). Server-only. */
  sessionSecrets: string[];
  sessionTtlDays: number;
  /** Once on, a request without a valid session is refused — old app builds stop working. */
  requireLogin: boolean;
  /** Discord user IDs whose sessions are refused. */
  bannedDiscordIds: Set<string>;

  upstreamBase: string;
  upstreamApiKey: string;
  // Steam Web API key for the achievement schema (emulator-template generator). Optional: when
  // unset, `/v1/app-schema/:appid` returns an empty achievement list.
  steamWebApiKey: string;
  upstreamTimeoutMs: number;
  gamelistTimeoutMs: number;
  // The depot package (manifests + key) is generated on demand upstream and can take minutes.
  depotPackageTimeoutMs: number;
  // DepotBox builds on demand. Leave time for the other providers in automatic mode.
  depotboxPackageTimeoutMs: number;
  depotboxLuaTimeoutMs: number;
  // How long user-facing upstream files (depot packages, fix archives, magicfiles, schemas) are
  // cached on disk before being refetched, to reduce load on the upstream providers.
  fileCacheTtlSeconds: number;
  fileCacheMaxMb: number;

  // DepotBox is the upstream for the gamelist, per-app Lua, game fixes, and the depot package
  // (manifests + key) that Drydock' native depot download uses.
  depotboxBase: string;
  depotboxApiKey: string;

  // Ryu (generator.ryuu.lol) is an additional depot-package upstream. Its `secure_download` returns
  // the same manifests+lua ZIP shape. The reseller auth code is passed as a query parameter.
  ryuBase: string;
  ryuAuthCode: string;

  // Global, ordered list of ACTIVE providers (`PROVIDER_SOURCES`). One toggle governs everything a
  // provider can supply — the gamelist, per-app Lua, and depot-package downloads. Any of "ryu",
  // "depotbox", "steamtools"; unknown names are dropped (so a list that still names the retired
  // "hubcap" keeps working). A provider not listed here is fully off (it never feeds the gamelist/Lua
  // nor is tried for depot downloads), and only a listed one can be chosen in the app. Default `ryu`
  // only; add more to re-enable (e.g. "depotbox,steamtools,ryu"). Falls back to the legacy
  // `DEPOT_PACKAGE_SOURCES`. Hubcap is not a proxy provider: users bring their own key to the app.
  providerSources: DepotPackageSourceName[];

  githubOwner: string;
  githubRepo: string;
  githubBranch: string;
  githubToken: string;
  // Repo directory of the per-app fixes (`{appid}.lua` + `{appid}.zip[.NNN]`, and the
  // `{depot}_{gid}.manifest` files of the builds they are locked to).
  fixDirectory: string;
  fixesManifestTtlSeconds: number;
  // Fixes are only offered for games that run from Steam alone; these launchers are held back.
  fixBlockedLaunchers: Launcher[];
  // Where a fix game's store page is read from (its publisher and third-party account notice).
  steamStoreBase: string;
  // Repo directory of the per-app Ubisoft "magicfiles" (`{appid}.zip`), relayed to the client.
  magicfilesDirectory: string;
  // Repo file listing per-app repacks (`{ "<appid>": [{ repacker, link }] }`) the proxy relays.
  repacksPath: string;
  repacksTtlSeconds: number;

  hmacSecrets: string[];
  hmacWindowSeconds: number;

  gamelistRefreshMinutes: number;
  filterNsfw: boolean;
  luaCacheTtlSeconds: number;

  // Flat repo directory of the Steam Service (OST) payload the proxy relays to clients.
  serviceDirectory: string;
  serviceVersionPath: string;
  serviceManifestTtlSeconds: number;

  luaRateWindowSeconds: number;
  luaRateMax: number;
  globalRateWindowSeconds: number;
  globalRateMax: number;
  // Depot packages make a provider build a package; a client needs one per game it downloads.
  depotRateWindowSeconds: number;
  depotRateMax: number;

  dataDir: string;
}

export function loadConfig(): Config {
  const requireAuth = boolean("REQUIRE_AUTH", true);

  // Resolve the active providers first: a provider's credential is only mandatory when that
  // provider is actually switched on. Previously every provider key was unconditionally required,
  // so running the default Ryu-only setup still demanded a SteamTools key and a DepotBox key that
  // were never used — while `RYU_AUTH_CODE`, the one credential the default configuration does
  // need, was optional and could be omitted silently.
  const providerSources = depotSourceList("PROVIDER_SOURCES", depotSourceList("DEPOT_PACKAGE_SOURCES", ["ryu"]));
  const activeProvider = (name: DepotPackageSourceName): boolean => providerSources.includes(name);
  const credential = (name: string, provider: DepotPackageSourceName): string => {
    if (!activeProvider(provider)) return optional(name, "");
    const value = required(name);
    // A value copied unchanged from .env.example would otherwise only fail on the first request.
    if (PLACEHOLDER_PATTERN.test(value)) {
      throw new Error(`${name} still holds the placeholder from .env.example`);
    }
    return value;
  };
  const githubToken = optional("GITHUB_TOKEN", "");
  if (githubToken && PLACEHOLDER_PATTERN.test(githubToken)) {
    throw new Error("GITHUB_TOKEN still holds the placeholder from .env.example");
  }

  const discordClientId = optional("DISCORD_CLIENT_ID", "");
  const discordClientSecret = optional("DISCORD_CLIENT_SECRET", "");
  const discordRedirectUri = optional("DISCORD_REDIRECT_URI", "");
  const sessionSecrets = list("SESSION_SECRET");
  const requireLogin = boolean("REQUIRE_LOGIN", false);
  if (discordClientId) {
    if (!discordClientSecret || !discordRedirectUri) {
      throw new Error("DISCORD_CLIENT_ID is set, so DISCORD_CLIENT_SECRET and DISCORD_REDIRECT_URI are required");
    }
    if (sessionSecrets.length === 0 || sessionSecrets.some((secret) => secret.length < 32)) {
      throw new Error("DISCORD_CLIENT_ID is set, so SESSION_SECRET needs at least one secret of 32+ characters");
    }
  }
  if (requireLogin && !discordClientId) {
    throw new Error("REQUIRE_LOGIN needs the Discord login configured (DISCORD_CLIENT_ID and friends)");
  }

  return {
    host: optional("HOST", "0.0.0.0"),
    port: integer("PORT", 8080, 1, 65535),
    trustProxy: trustProxySetting("TRUST_PROXY", "loopback,linklocal,uniquelocal"),
    requireAuth,

    discordClientId,
    discordClientSecret,
    discordRedirectUri,
    discordApiBase: optional("DISCORD_API_BASE", "https://discord.com/api").replace(/\/+$/, ""),
    sessionSecrets,
    sessionTtlDays: Math.max(integer("SESSION_TTL_DAYS", 7, 1), 1),
    requireLogin,
    bannedDiscordIds: new Set(list("BANNED_DISCORD_IDS")),

    upstreamBase: optional("STEAMTOOLS_API_BASE", "https://api.steamtools.app").replace(/\/+$/, ""),
    upstreamApiKey: credential("STEAMTOOLS_API_KEY", "steamtools"),
    steamWebApiKey: optional("STEAM_WEB_API_KEY", ""),
    upstreamTimeoutMs: integer("UPSTREAM_TIMEOUT_MS", 30_000, 1),
    gamelistTimeoutMs: integer("GAMELIST_TIMEOUT_MS", 120_000, 1),
    depotPackageTimeoutMs: integer("DEPOT_PACKAGE_TIMEOUT_MS", 300_000, 1),
    depotboxPackageTimeoutMs: integer("DEPOTBOX_PACKAGE_TIMEOUT_MS", integer("DEPOT_PACKAGE_TIMEOUT_MS", 900_000, 1), 1),
    depotboxLuaTimeoutMs: integer("DEPOTBOX_LUA_TIMEOUT_MS", 300_000, 1),
    fileCacheTtlSeconds: integer("FILE_CACHE_TTL_SECONDS", 86_400, 0),
    fileCacheMaxMb: integer("FILE_CACHE_MAX_MB", 2048, 0),

    depotboxBase: optional("DEPOTBOX_BASE", "https://depotbox.lol").replace(/\/+$/, ""),
    depotboxApiKey: credential("DEPOTBOX_API_KEY", "depotbox"),

    ryuBase: optional("RYU_API_BASE", "https://generator.ryuu.lol").replace(/\/+$/, ""),
    ryuAuthCode: credential("RYU_AUTH_CODE", "ryu"),


    // One global provider toggle for gamelist + Lua + depot. Default Ryu only; DepotBox/SteamTools
    // stay wired and come back by adding them here. `DEPOT_PACKAGE_SOURCES` is honoured as a fallback.
    providerSources,

    githubOwner: optional("GITHUB_OWNER", "NhMarco"),
    githubRepo: optional("GITHUB_REPO", "MFB"),
    githubBranch: optional("GITHUB_BRANCH", "main"),
    githubToken,
    fixDirectory: optional("FIX_DIRECTORY", "Files/fix").replace(/^\/+|\/+$/g, ""),
    fixesManifestTtlSeconds: integer("FIXES_MANIFEST_TTL_SECONDS", 300, 0),
    fixBlockedLaunchers: parseBlockedLaunchers(process.env.FIX_BLOCKED_LAUNCHERS),
    steamStoreBase: optional("STEAM_STORE_BASE", "https://store.steampowered.com").replace(/\/+$/, ""),
    magicfilesDirectory: optional("MAGICFILES_DIRECTORY", "Files/magicfiles").replace(/^\/+|\/+$/g, ""),
    repacksPath: optional("REPACKS_PATH", "Files/repacks.json").replace(/^\/+/, ""),
    repacksTtlSeconds: integer("REPACKS_TTL_SECONDS", 300, 0),

    // Auth is only truly optional when explicitly disabled (local testing).
    hmacSecrets: requireAuth ? secretList("DRYDOCK_HMAC_SECRET") : [],
    hmacWindowSeconds: integer("HMAC_WINDOW_SECONDS", 300, 1),

    gamelistRefreshMinutes: integer("GAMELIST_REFRESH_MINUTES", 60, 1),
    filterNsfw: boolean("FILTER_NSFW", false),
    luaCacheTtlSeconds: integer("LUA_CACHE_TTL_SECONDS", 900, 0),

    serviceDirectory: optional("SERVICE_DIRECTORY", "Files/OST").replace(/^\/+|\/+$/g, ""),
    serviceVersionPath: optional("SERVICE_VERSION_PATH", "Files/OST/version.json").replace(/^\/+/, ""),
    serviceManifestTtlSeconds: integer("SERVICE_MANIFEST_TTL_SECONDS", 300, 0),

    luaRateWindowSeconds: integer("LUA_RATE_WINDOW_SECONDS", 60, 1),
    luaRateMax: integer("LUA_RATE_MAX", 30, 1),
    globalRateWindowSeconds: integer("GLOBAL_RATE_WINDOW_SECONDS", 60, 1),
    globalRateMax: integer("GLOBAL_RATE_MAX", 120, 1),
    depotRateWindowSeconds: integer("DEPOT_RATE_WINDOW_SECONDS", 60, 1),
    depotRateMax: integer("DEPOT_RATE_MAX", 20, 1),

    dataDir: resolve(optional("DATA_DIR", "./data")),
  };
}
