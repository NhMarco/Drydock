// Proxies a single generated .lua by AppID. This is the expensive upstream call, so it
// carries a per-client rate limit (30/min by default) and a short server-side cache so a
// popular title does not trigger one upstream generation per client.

import type { FastifyInstance, preHandlerHookHandler } from "fastify";
import type { Config } from "../config.js";
import type { LuaSource } from "../depotbox.js";
import type { LuaResult } from "../upstream.js";
import { sendUpstreamError } from "../routeError.js";
import { sanitizeLua } from "../luaSanitize.js";
import { cleanLua } from "../luaClean.js";
import { isValidAppId } from "../appId.js";

const MAX_CACHE_ENTRIES = 5_000;

interface CachedLua {
  body: string;
  contentType: string;
  expiresAt: number;
}

interface PendingLua {
  body: string;
  contentType: string;
  removed: number;
}

function getFreshLru<T extends { expiresAt: number }>(
  cache: Map<string, T>,
  key: string,
  now: number,
): T | undefined {
  const entry = cache.get(key);
  if (!entry) return undefined;
  if (entry.expiresAt <= now) {
    cache.delete(key);
    return undefined;
  }
  cache.delete(key);
  cache.set(key, entry);
  return entry;
}

function setBoundedLru<T>(cache: Map<string, T>, key: string, value: T, maxEntries: number): void {
  cache.delete(key);
  while (cache.size >= maxEntries) {
    const oldestKey = cache.keys().next().value;
    if (oldestKey === undefined) break;
    cache.delete(oldestKey);
  }
  cache.set(key, value);
}

/** A Lua source the user can also pick a single provider of (`?source=`), as `MergedLuaSource`. */
interface ChoosableLuaSource extends LuaSource {
  names?: () => string[];
  fetchLua(appid: string, only?: string): Promise<LuaResult>;
}

export function registerLuaRoute(
  app: FastifyInstance,
  config: Config,
  client: ChoosableLuaSource,
  authHook: preHandlerHookHandler,
): void {
  const cache = new Map<string, CachedLua>();
  const inFlight = new Map<string, Promise<PendingLua>>();

  const sweep = setInterval(() => {
    const now = Date.now();
    for (const [key, value] of cache) if (value.expiresAt <= now) cache.delete(key);
  }, 60_000);
  sweep.unref();
  app.addHook("onClose", async () => clearInterval(sweep));

  app.get<{ Params: { appid: string }; Querystring: { source?: string } }>(
    "/v1/lua/:appid",
    {
      preHandler: authHook,
      config: {
        rateLimit: {
          max: config.luaRateMax,
          timeWindow: config.luaRateWindowSeconds * 1000,
        },
      },
    },
    async (req, reply) => {
      const { appid } = req.params;
      if (!isValidAppId(appid)) {
        return reply.code(400).send({ error: "invalid_appid" });
      }
      // `source`: the provider the user picked in the app, asked alone and cached apart.
      const chosen = req.query.source;
      if (chosen !== undefined && !(client.names?.() ?? []).includes(chosen)) {
        return reply.code(400).send({ error: "unknown_source" });
      }
      const key = chosen === undefined ? appid : `${appid}:${chosen}`;

      const cached = getFreshLru(cache, key, Date.now());
      if (cached) {
        return reply
          .code(200)
          .header("Content-Type", cached.contentType)
          .header("X-Cache", "HIT")
          .send(cached.body);
      }

      try {
        let pending = inFlight.get(key);
        if (!pending) {
          pending = (async () => {
            const result = await client.fetchLua(appid, chosen);
            // Drop broken keyless `addappid(<depotid>)` depot lines the upstream sometimes emits; they
            // make the whole unlock fail. Then the provider's comments go and Drydock's header goes on —
            // in that order, since the sanitizer reads commented-out `setManifestid` lines. The cached +
            // served copy is the cleaned one.
            const sanitized = sanitizeLua(result.body);
            const body = cleanLua(sanitized.body, appid);
            if (config.luaCacheTtlSeconds > 0) {
              setBoundedLru(
                cache,
                key,
                {
                  body,
                  contentType: result.contentType,
                  expiresAt: Date.now() + config.luaCacheTtlSeconds * 1000,
                },
                MAX_CACHE_ENTRIES,
              );
            }
            return { body, contentType: result.contentType, removed: sanitized.removed };
          })().finally(() => {
            inFlight.delete(key);
          });
          inFlight.set(key, pending);
        }

        const result = await pending;
        if (result.removed > 0) {
          req.log.info({ appid, removed: result.removed }, "Stripped keyless addappid depot line(s) from upstream Lua.");
        }
        return reply
          .code(200)
          .header("Content-Type", result.contentType)
          .header("X-Cache", "MISS")
          .send(result.body);
      } catch (error) {
        return sendUpstreamError(reply, req.log, error, `lua ${appid}`);
      }
    },
  );
}
