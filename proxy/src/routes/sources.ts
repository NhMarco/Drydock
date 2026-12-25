// Which provider has an app, and how current its unlock is — what the app lists when the user picks a
// source for "Add to Steam" or a download.
//
//   GET /v1/sources/:appid -> { sources: [{ name, listed, updated }] }
//
// `sources` follows `PROVIDER_SOURCES` (the order "automatic" tries them in). `listed` is `null` for a
// provider whose list names every Steam app (SteamTools), so it cannot say; `updated` is Unix seconds
// where the provider's list dates its unlocks (Ryu), else `null`. A provider not indexed yet (the
// gamelist has not been fetched since start) is reported as `listed: null` too.

import type { FastifyInstance, preHandlerHookHandler } from "fastify";
import type { DepotPackageSourceName } from "../config.js";
import type { ProviderIndex } from "../providerIndex.js";
import type { ProviderCooldown } from "../merged.js";
import { parseAppId } from "../appId.js";

export function registerSourcesRoute(
  app: FastifyInstance,
  providers: readonly DepotPackageSourceName[],
  index: ProviderIndex,
  authHook: preHandlerHookHandler,
  cooldown?: ProviderCooldown,
): void {
  app.get<{ Params: { appid: string } }>("/v1/sources/:appid", { preHandler: authHook }, async (req, reply) => {
    const id = parseAppId(req.params.appid);
    if (id === null) return reply.code(400).send({ error: "invalid_appid" });
    const sources = providers.map((name) => {
      const answer = index.lookup(name, id);
      const retry = cooldown?.retryAfterSeconds(name);
      return {
        name, listed: answer?.listed ?? null, updated: answer?.updated ?? null,
        ...(index.isStale(name) ? { catalog_stale: true } : {}),
        ...(retry ? { retry_after_seconds: retry } : {}),
      };
    });
    return reply.code(200).header("Cache-Control", "no-store").send({ sources });
  });
}
