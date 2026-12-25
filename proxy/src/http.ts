// Deadline handling shared by the upstream clients (steamtools, DepotBox, Ryu, GitHub). Each client
// passes its own error type, so routes keep mapping failures by `instanceof` — including a deadline
// that expires while a body is still being read, which surfaces as an abort rather than a client error.

import { isIP } from "node:net";
import { PassThrough, Readable } from "node:stream";
import { Agent } from "undici";

// Node's fetch otherwise times out waiting for headers after five minutes.
// The per-request AbortController still bounds the complete download.
const longRequestAgent = new Agent({ headersTimeout: 0 });

export interface Deadline {
  /** How the upstream is named in error messages, e.g. "DepotBox". */
  label: string;
  /** Builds the client's own error type from an HTTP status, a message and, for a 429, the wait. */
  error: (status: number, message: string, retryAfterSeconds?: number) => Error;
}

// Headers that carry an upstream credential. They are only ever sent to the origin they belong to.
const CREDENTIAL_HEADERS = new Set(["x-api-key", "authorization"]);
const REDIRECT_STATUSES = new Set([301, 302, 303, 307, 308]);
const MAXIMUM_REDIRECTS = 5;
const MAXIMUM_RETRY_AFTER_SECONDS = 900;

function isPrivateIpv4(ip: string): boolean {
  const parts = ip.split(".").map((segment) => Number.parseInt(segment, 10));
  if (parts.length !== 4 || parts.some((octet) => !Number.isInteger(octet) || octet < 0 || octet > 255)) {
    return true;
  }
  const [a, b, c, d] = parts as [number, number, number, number];
  if (a === 0 || a === 10 || a === 127) return true;
  if (a === 169 && b === 254) return true;
  if (a === 172 && b >= 16 && b <= 31) return true;
  if (a === 192 && b === 168) return true;
  if (a === 100 && b >= 64 && b <= 127) return true;
  if (a === 255 && b === 255 && c === 255 && d === 255) return true;
  return false;
}

function isPrivateHost(hostname: string): boolean {
  const host = hostname.replace(/^\[|\]$/g, "").replace(/\.+$/, "").toLowerCase();
  if (!host || host === "localhost" || host.endsWith(".localhost") || host.endsWith(".local")) {
    return true;
  }
  const ipVersion = isIP(host);
  if (ipVersion === 4) return isPrivateIpv4(host);
  if (ipVersion === 6) {
    if (host === "::" || host === "::1") return true;
    const mappedDotted = /^::ffff:(\d+\.\d+\.\d+\.\d+)$/i.exec(host);
    if (mappedDotted) return isPrivateIpv4(mappedDotted[1]!);
    const mappedHex = /^::ffff:([0-9a-f]{1,4}):([0-9a-f]{1,4})$/i.exec(host);
    if (mappedHex) {
      const hi = Number.parseInt(mappedHex[1]!, 16);
      const lo = Number.parseInt(mappedHex[2]!, 16);
      return isPrivateIpv4(`${hi >> 8}.${hi & 0xff}.${lo >> 8}.${lo & 0xff}`);
    }
    if (/^fe[89ab][0-9a-f]?:/i.test(host) || /^f[cd][0-9a-f]{2}:/i.test(host)) return true;
  }
  return false;
}

const deadlines = new WeakMap<object, () => void>();

export function clearDeadline(target: object | null | undefined): void {
  if (!target) return;
  const clear = deadlines.get(target);
  if (!clear) return;
  deadlines.delete(target);
  clear();
}

export async function releaseResponse(response: Response): Promise<void> {
  clearDeadline(response);
  await response.body?.cancel().catch(() => {});
}

// A timeout maps to 504, anything else to 502 — the same whether it happens before or after the headers.
function failure(timedOut: boolean, { label, error }: Deadline): Error {
  return timedOut ? error(504, `${label} request timed out.`) : error(502, `${label} request failed.`);
}

function isAbort(error: unknown): boolean {
  return error instanceof Error && (error.name === "AbortError" || error.name === "TimeoutError");
}

// Seconds from `Retry-After` (seconds or HTTP-date), or from `X-RateLimit-Reset` (relative or
// Unix epoch seconds). Clamped so an upstream epoch timestamp never locks out a provider for years.
export function retryAfterSeconds(headers: Headers): number | undefined {
  const retryAfter = headers.get("retry-after")?.trim();
  if (retryAfter) {
    if (/^\d+$/.test(retryAfter)) {
      const seconds = Number.parseInt(retryAfter, 10);
      if (Number.isFinite(seconds) && seconds >= 0) {
        return Math.min(seconds, MAXIMUM_RETRY_AFTER_SECONDS);
      }
    } else {
      const dateMs = Date.parse(retryAfter);
      if (Number.isFinite(dateMs)) {
        const seconds = Math.max(0, Math.ceil((dateMs - Date.now()) / 1000));
        return Math.min(seconds, MAXIMUM_RETRY_AFTER_SECONDS);
      }
    }
  }
  const reset = headers.get("x-ratelimit-reset")?.trim();
  if (reset && /^\d+$/.test(reset)) {
    const value = Number.parseInt(reset, 10);
    if (Number.isFinite(value) && value >= 0) {
      const seconds =
        value > 1_000_000_000 ? Math.max(0, value - Math.floor(Date.now() / 1000)) : value;
      return Math.min(seconds, MAXIMUM_RETRY_AFTER_SECONDS);
    }
  }
  return undefined;
}

function withoutCredentials(headers: Record<string, string>): Record<string, string> {
  return Object.fromEntries(Object.entries(headers).filter(([name]) => !CREDENTIAL_HEADERS.has(name.toLowerCase())));
}

// Fetches `url` under a deadline of `timeoutMs`. The deadline normally also covers reading the body; a
// `streamed` body is piped to the client and read at the client's pace, so its deadline ends once the
// headers have arrived.
//
// Redirects are followed here rather than by fetch, which would forward an `x-api-key` header to
// whatever host a provider redirects to. A 429 becomes the client's error with the requested wait.
export async function fetchWithDeadline(
  url: string,
  headers: Record<string, string>,
  timeoutMs: number,
  deadline: Deadline,
  streamed = false,
): Promise<Response> {
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), timeoutMs);
  timer.unref();
  let cleared = false;
  const clear = (): void => {
    if (cleared) return;
    cleared = true;
    clearTimeout(timer);
  };
  let handedOff = false;
  try {
    let target = new URL(url);
    let sent = headers;
    for (let redirects = 0; ; redirects += 1) {
      let response: Response;
      try {
        response = await fetch(target, {
          headers: sent, signal: controller.signal, redirect: "manual",
          ...(timeoutMs >= 300_000 ? { dispatcher: longRequestAgent } : {}),
        });
      } catch {
        throw failure(controller.signal.aborted, deadline);
      }
      const location = response.headers.get("location");
      if (REDIRECT_STATUSES.has(response.status) && location) {
        await response.body?.cancel().catch(() => {});
        if (redirects >= MAXIMUM_REDIRECTS) throw deadline.error(502, `${deadline.label} redirected too often.`);
        let next: URL;
        try {
          next = new URL(location, target);
        } catch {
          throw deadline.error(502, `${deadline.label} sent an invalid redirect.`);
        }
        if (next.protocol !== "https:" && next.protocol !== "http:") {
          throw deadline.error(502, `${deadline.label} redirected to an unsupported protocol.`);
        }
        if (target.protocol === "https:" && next.protocol !== "https:") {
          throw deadline.error(502, `${deadline.label} attempted an insecure redirect downgrade.`);
        }
        if (!isPrivateHost(target.hostname) && isPrivateHost(next.hostname)) {
          throw deadline.error(502, `${deadline.label} redirected to a restricted address.`);
        }
        if (next.origin !== target.origin) sent = withoutCredentials(sent);
        target = next;
        continue;
      }
      if (response.status === 429) {
        await response.body?.cancel().catch(() => {});
        throw deadline.error(429, `${deadline.label} rate limit reached.`, retryAfterSeconds(response.headers));
      }
      if (streamed) {
        clear();
      } else {
        deadlines.set(response, clear);
        if (response.body) deadlines.set(response.body, clear);
      }
      handedOff = true;
      return response;
    }
  } finally {
    if (streamed || !handedOff) clear();
  }
}

// Awaits a buffered body read (`response.text()`, `response.json()`) with its failures mapped.
export async function readBody<T>(read: Promise<T>, deadline: Deadline, response?: Response): Promise<T> {
  try {
    return await read;
  } catch (error) {
    throw failure(isAbort(error), deadline);
  } finally {
    clearDeadline(response);
  }
}

// The response body as a Node stream whose failures are mapped. A consumer that stops reading early
// (a client disconnecting, a failed cache write) cancels the upstream body.
export function streamBody(body: ReadableStream<Uint8Array>, deadline: Deadline): Readable {
  const source = Readable.fromWeb(body as Parameters<typeof Readable.fromWeb>[0]);
  const output = new PassThrough();
  const clear = (): void => clearDeadline(body);
  source.once("end", clear);
  source.once("close", clear);
  source.on("error", (error) => {
    clear();
    output.destroy(failure(isAbort(error), deadline));
  });
  output.once("close", () => {
    clear();
    source.destroy();
  });
  return source.pipe(output);
}
