// Drydock proxy entry point. Wires configuration, security middleware, the gamelist cache,
// and the routes, then starts listening. See README.md for the full request contract.

import { createRequire } from "node:module";
import { join } from "node:path";
import Fastify, { type FastifyServerOptions } from "fastify";
import helmet from "@fastify/helmet";
import rateLimit from "@fastify/rate-limit";
import { loadConfig, type DepotPackageSourceName } from "./config.js";
import { SteamToolsClient } from "./upstream.js";
import { DepotBoxClient } from "./depotbox.js";
import { RyuClient } from "./ryu.js";
import { GitHubClient } from "./github.js";
import { MergedGamelistSource, MergedLuaSource, ProviderCooldown } from "./merged.js";
import type { LuaSource } from "./depotbox.js";
import { GamelistCache } from "./gamelistCache.js";
import { ServiceCache } from "./serviceCache.js";
import { DenuvoFixesCache } from "./denuvoFixesCache.js";
import { LauncherIndex, steamStoreFacts } from "./launcherCheck.js";
import { ProviderIndex } from "./providerIndex.js";
import { registerSourcesRoute } from "./routes/sources.js";
import { RepacksCache } from "./repacksCache.js";
import { attachSession, clientKey, createAuthHook, redactAuthUrl } from "./auth.js";
import { DiscordClient, registerDiscordAuthRoutes } from "./discordAuth.js";
import { FileCache } from "./fileCache.js";
import { registerHealthRoute } from "./routes/health.js";
import { registerGamelistRoute } from "./routes/gamelist.js";
import { registerLuaRoute } from "./routes/lua.js";
import { registerServiceRoutes } from "./routes/service.js";
import { registerMagicfilesRoute } from "./routes/magicfiles.js";
import { registerDenuvoFixesRoutes } from "./routes/denuvoFixes.js";
import { registerRepacksRoute } from "./routes/repacks.js";
import { registerSchemaRoute } from "./routes/schema.js";
import { registerDepotRoutes } from "./routes/depot.js";

const require = createRequire(import.meta.url);

function devPrettyTransport(): FastifyServerOptions["logger"] extends infer L
  ? L extends { transport?: infer T }
    ? { transport: T } | Record<string, never>
    : never
  : never {
  try {
    require.resolve("pino-pretty");
    return { transport: { target: "pino-pretty" } };
  } catch {
    return {};
  }
}

async function main(): Promise<void> {
  const config = loadConfig();
  const isProduction = process.env.NODE_ENV === "production";

  const options: FastifyServerOptions = {
    trustProxy: config.trustProxy,
    // A gzipped gamelist can be a few MB; keep the body limit tiny since we only accept GETs.
    bodyLimit: 4096,
    logger: {
      level: process.env.LOG_LEVEL ?? "info",
      serializers: {
        req(request) {
          return {
            method: request.method,
            url: typeof request.url === "string" ? redactAuthUrl(request.url) : request.url,
            hostname: request.hostname,
            remoteAddress: request.ip,
          };
        },
      },
      ...(isProduction ? {} : devPrettyTransport()),
    },
  };
  const app = Fastify(options);

  await app.register(helmet, { contentSecurityPolicy: false });

  // Before the limiter: a logged-in request is counted against its account, not its address.
  attachSession(app, config);

  // Global per-client limiter (per account when logged in, else per address). Individual routes
  // tighten or disable this via their own config.
  await app.register(rateLimit, {
    global: true,
    max: config.globalRateMax,
    timeWindow: config.globalRateWindowSeconds * 1000,
    keyGenerator: clientKey,
  });

  const client = new SteamToolsClient(config);
  const depotbox = new DepotBoxClient(config);
  const ryu = new RyuClient(config);
  const github = new GitHubClient(config);

  // One global provider toggle (PROVIDER_SOURCES, ordered) governs the gamelist, Lua and depot. Each
  // active provider contributes what it can; a deactivated one (not in the list) never feeds any of
  // them. Order = priority (index 0 wins on shared AppIDs / is tried first for Lua and packages).
  const providerRegistry: Record<DepotPackageSourceName, LuaSource & { fetchGamelist(): Promise<string> }> = {
    ryu,
    depotbox,
    steamtools: client,
  };
  const activeProviders = config.providerSources.map((name) => ({ name, source: providerRegistry[name] }));
  app.log.info({ providers: config.providerSources }, "Active providers (gamelist / lua / depot).");
  // Which apps each provider lists, for the app's source picker; filled by the gamelist merge.
  const providerIndex = new ProviderIndex(join(config.dataDir, "provider-index.json"), app.log);
  await providerIndex.load();
  const gamelistSource = new MergedGamelistSource(activeProviders, app.log, providerIndex);
  // Shared, so a provider that rate limits Lua requests is also left alone for depot packages.
  const cooldown = new ProviderCooldown();
  const luaSource = new MergedLuaSource(activeProviders, app.log, cooldown);
  const cache = new GamelistCache(config, gamelistSource, app.log);
  const serviceCache = new ServiceCache(config, github, app.log);
  const launcherIndex = new LauncherIndex({
    blocked: config.fixBlockedLaunchers,
    file: join(config.dataDir, "fix-launchers.json"),
    fetchFacts: steamStoreFacts(config.steamStoreBase),
    log: app.log,
  });
  const denuvoFixesCache = new DenuvoFixesCache(config, github, app.log, launcherIndex);
  const repacksCache = new RepacksCache(config, github, app.log);
  // Disk cache (24h) for user-facing upstream files, so each is pulled from its provider at most
  // once a day.
  const fileCache = new FileCache(
    config.dataDir,
    config.fileCacheTtlSeconds * 1000,
    app.log,
    config.fileCacheMaxMb * 1024 * 1024,
  );
  const authHook = createAuthHook(config);
  // The login routes themselves: signed by the app, but it has no session yet.
  const loginAuthHook = createAuthHook(config, { allowWithoutLogin: true });
  app.addHook("onClose", async () => {
    authHook.stop?.();
    loginAuthHook.stop?.();
  });

  registerHealthRoute(app, cache);
  registerGamelistRoute(app, config, cache, authHook);
  registerLuaRoute(app, config, luaSource, authHook);
  registerServiceRoutes(app, github, serviceCache, authHook);
  registerMagicfilesRoute(app, config, github, fileCache, authHook);
  registerDenuvoFixesRoutes(app, github, denuvoFixesCache, authHook);
  registerRepacksRoute(app, repacksCache, authHook);
  registerSchemaRoute(app, config, fileCache, authHook);
  registerDepotRoutes(app, { ryu, depotbox, steamtools: client, luas: luaSource }, config.providerSources, fileCache, authHook, cooldown, {
    rateMax: config.depotRateMax,
    rateWindowMs: config.depotRateWindowSeconds * 1000,
  });
  registerSourcesRoute(app, config.providerSources, providerIndex, authHook, cooldown);
  registerDiscordAuthRoutes(app, config, new DiscordClient(config), loginAuthHook);

  if (!config.requireAuth) {
    app.log.warn("REQUIRE_AUTH is disabled — HMAC verification is OFF. Use this only for local testing.");
  }
  app.log.info(
    { available: config.discordClientId.length > 0, required: config.requireLogin, trustProxy: config.trustProxy },
    "Discord login.",
  );
  if (!config.githubToken) {
    // Not fatal: the gamelist, Lua and depot routes work without it. Say so explicitly, because the
    // alternative is a self-hoster discovering it as four endpoints mysteriously returning 404.
    app.log.warn(
      { owner: config.githubOwner, repo: config.githubRepo },
      "GITHUB_TOKEN is unset — /v1/service/*, /v1/denuvo-fixes*, /v1/repacks and " +
        "/v1/magicfiles will fail if the payload repository is private. Everything else works.",
    );
  }

  let shuttingDown = false;
  const shutdown = async (signal: string): Promise<void> => {
    if (shuttingDown) return;
    shuttingDown = true;
    app.log.info({ signal }, "Shutting down.");
    cache.stop();
    fileCache.stop();
    try {
      await app.close();
    } catch (error) {
      app.log.warn({ err: error }, "Error during graceful HTTP server close.");
    }
    process.exit(0);
  };
  process.on("SIGTERM", () => void shutdown("SIGTERM"));
  process.on("SIGINT", () => void shutdown("SIGINT"));

  // Load any persisted gamelist snapshot so listening can begin immediately even on a cold boot;
  // initial/periodic refreshes run in the background right after the socket starts accepting traffic.
  await cache.loadPersisted();
  // Begin evicting expired file-cache entries. Without this the depot ZIPs and magicfiles only ever
  // accumulated — an expired entry counted as a miss but its bytes stayed on disk forever.
  fileCache.start();
  // Learn which fix games need a third-party launcher before the first client asks: until a game's
  // store page has been read, its fix is held back.
  void denuvoFixesCache.getFixes().catch((error) => app.log.warn({ err: error }, "Fix list warm-up failed."));

  await app.listen({ host: config.host, port: config.port });
  cache.startBackground();
}

main().catch((error) => {
  // eslint-disable-next-line no-console
  console.error("Fatal startup error:", error);
  process.exit(1);
});
