// Serves the per-app repacks list (external download sources) through the proxy.
//
//   GET /v1/repacks -> { repacks: [{ appid, sources: [{ repacker, link }] }] }
//
// The list is validated and briefly cached (repacksCache.ts). There are no file downloads here:
// each source is just an http(s) link the client opens in the user's browser.

import type { FastifyInstance, preHandlerHookHandler } from "fastify";
import { sendGitHubError } from "../routeError.js";
import type { RepacksCache } from "../repacksCache.js";

export function registerRepacksRoute(
  app: FastifyInstance,
  cache: RepacksCache,
  authHook: preHandlerHookHandler,
): void {
  app.get("/v1/repacks", { preHandler: authHook }, async (req, reply) => {
    try {
      const repacks = await cache.getRepacks();
      return reply.code(200).header("Cache-Control", "no-store").send({ repacks });
    } catch (error) {
      return sendGitHubError(reply, req.log, error, "repacks", false);
    }
  });
}
