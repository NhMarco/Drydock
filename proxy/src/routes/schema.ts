// Per-app achievement schema for the local emulator-template generator. The Steam Web API key
// lives only here (server-side); the client asks the proxy, never Steam directly. Returns the
// gbe_fork `achievements.json` array (icons as full CDN URLs), or `[]` when there is no key, no
// achievements, or the upstream fails — the generator treats an empty list as "no achievements".
//
// A successfully built schema is stored in the shared 24h disk `FileCache`, so the Steam Web API is
// hit at most once per app per day and the cache survives proxy restarts (unlike the old in-memory
// map). Empty `[]` fallbacks from a missing key / upstream failure are NOT cached, so a transient
// error isn't pinned for a day.

import { Readable } from "node:stream";

import type { FastifyInstance, preHandlerHookHandler } from "fastify";
import type { Config } from "../config.js";
import type { FileCache } from "../fileCache.js";
import { fetchWithDeadline, readBody, type Deadline } from "../http.js";
import { isValidAppId } from "../appId.js";

const SCHEMA_CONTENT_TYPE = "application/json; charset=utf-8";
const SCHEMA_DEADLINE: Deadline = {
  label: "Steam Web API",
  error: (_status, message) => new Error(message),
};

export function registerSchemaRoute(
  app: FastifyInstance,
  config: Config,
  fileCache: FileCache,
  authHook: preHandlerHookHandler,
): void {
  const inFlight = new Map<string, Promise<string | null>>();

  app.get<{ Params: { appid: string } }>(
    "/v1/app-schema/:appid",
    { preHandler: authHook },
    async (req, reply) => {
      const { appid } = req.params;
      if (!isValidAppId(appid)) return reply.code(400).send({ error: "invalid_appid" });

      // An uncached empty list (no key, upstream failure) — never stored, so it retries next time.
      const emptyUncached = () =>
        reply.code(200).header("Content-Type", SCHEMA_CONTENT_TYPE).header("X-Cache", "MISS").send("[]");

      if (!config.steamWebApiKey) return emptyUncached();

      const cacheKey = `app-schema:${appid}`;
      const cached = await fileCache.get(cacheKey);
      if (cached) {
        return reply
          .code(200)
          .header("Content-Type", cached.contentType)
          .header("Content-Length", cached.contentLength)
          .header("X-Cache", "HIT")
          .send(cached.stream());
      }

      const cdn = `https://steamcdn-a.akamaihd.net/steamcommunity/public/images/apps/${appid}/`;
      const iconUrl = (value: unknown): string => {
        const raw = String(value ?? "").trim();
        if (!raw) return "";
        if (raw.startsWith("http://") || raw.startsWith("https://")) return raw;
        return cdn + raw + (raw.endsWith(".jpg") ? "" : ".jpg");
      };

      let pending = inFlight.get(appid);
      if (!pending) {
        pending = (async (): Promise<string | null> => {
          try {
            const url =
              "https://api.steampowered.com/ISteamUserStats/GetSchemaForGame/v2/" +
              `?key=${encodeURIComponent(config.steamWebApiKey)}&appid=${appid}&l=english`;
            const response = await fetchWithDeadline(url, {}, 30_000, SCHEMA_DEADLINE);
            if (!response.ok) {
              await response.body?.cancel().catch(() => {});
              return null;
            }
            const payload = await readBody(response.json(), SCHEMA_DEADLINE, response);
            const stats =
              (payload as { game?: { availableGameStats?: { achievements?: unknown[] } } })?.game
                ?.availableGameStats?.achievements ?? [];
            const achievements = (Array.isArray(stats) ? stats : [])
              .filter((entry): entry is Record<string, unknown> => typeof entry === "object" && entry !== null)
              .map((entry) => ({
                name: String(entry.name ?? ""),
                defaultvalue: Number(entry.defaultvalue ?? 0) || 0,
                displayName: String(entry.displayName ?? ""),
                hidden: Number(entry.hidden ?? 0) || 0,
                description: String(entry.description ?? ""),
                icon: iconUrl(entry.icon),
                icongray: iconUrl(entry.icongray),
              }));
            const body = JSON.stringify(achievements, null, 4);

            if (config.fileCacheTtlSeconds > 0) {
              // Cache the successful schema on disk once; ignore disk failures so we still serve `body`.
              await fileCache.put(cacheKey, Readable.from(body), SCHEMA_CONTENT_TYPE).catch(() => {});
            }
            return body;
          } catch (error) {
            const message =
              error instanceof Error
                ? error.message.split(config.steamWebApiKey).join("[REDACTED]")
                : "upstream error";
            req.log.warn({ appid, message }, "App-schema upstream error; returning empty list.");
            return null;
          }
        })().finally(() => {
          inFlight.delete(appid);
        });
        inFlight.set(appid, pending);
      }

      const body = await pending;
      if (body === null) return emptyUncached();
      return reply
        .code(200)
        .header("Content-Type", SCHEMA_CONTENT_TYPE)
        .header("X-Cache", "MISS")
        .send(body);
    },
  );
}
