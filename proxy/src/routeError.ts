// Shared route error mapping for GitHub-backed and upstream provider routes so 404/504/502
// translation and structured logging stay consistent without repeating handlers per file.

import type { FastifyBaseLogger, FastifyReply } from "fastify";
import { GitHubError } from "./github.js";
import { UpstreamError } from "./upstream.js";

export function sendGitHubError(
  reply: FastifyReply,
  log: FastifyBaseLogger,
  error: unknown,
  context: string,
  map404 = true,
): FastifyReply {
  if (error instanceof GitHubError) {
    const status = map404 && error.status === 404 ? 404 : error.status === 504 ? 504 : 502;
    log.warn({ context, githubStatus: error.status }, "GitHub error while serving payload.");
    return reply.code(status).send({ error: status === 404 ? "not_found" : "upstream_error" });
  }
  log.error({ err: error, context }, "Unexpected GitHub route error.");
  return reply.code(502).send({ error: "upstream_error" });
}

export function sendUpstreamError(
  reply: FastifyReply,
  log: FastifyBaseLogger,
  error: unknown,
  context: string,
): FastifyReply {
  if (error instanceof UpstreamError) {
    const status = error.status === 404 ? 404 : error.status === 504 ? 504 : 502;
    log.warn({ context, upstreamStatus: error.status }, "Upstream error while serving payload.");
    return reply.code(status).send({ error: status === 404 ? "not_found" : "upstream_error" });
  }
  log.error({ err: error, context }, "Unexpected upstream route error.");
  return reply.code(502).send({ error: "upstream_error" });
}
