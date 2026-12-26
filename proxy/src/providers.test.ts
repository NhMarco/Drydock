import assert from "node:assert/strict";
import test from "node:test";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { Readable, Writable } from "node:stream";
import { pipeline } from "node:stream/promises";
import { createServer, type IncomingHttpHeaders, type RequestListener, type Server } from "node:http";
import Fastify, { type FastifyBaseLogger } from "fastify";
import { DenuvoFixesCache } from "./denuvoFixesCache.js";
import { FileCache } from "./fileCache.js";
import { LauncherIndex } from "./launcherCheck.js";
import { MergedGamelistSource, MergedLuaSource, looksLikeLua } from "./merged.js";
import { ProviderCooldown } from "./merged.js";
import { UpstreamError, upstreamError } from "./upstream.js";
import { fetchWithDeadline, readBody, releaseResponse, retryAfterSeconds, type Deadline } from "./http.js";
import { requireZip } from "./packageCheck.js";
import { registerDepotRoutes, type DepotUpstreams } from "./routes/depot.js";
import { loadConfig } from "./config.js";
import { RyuClient } from "./ryu.js";
import { compactEntries } from "./gamelistCache.js";
import type { Config } from "./config.js";
import type { RawStream } from "./depotbox.js";

const log = { info() {}, warn() {}, error() {} } as unknown as FastifyBaseLogger;
const TEST: Deadline = { label: "Test", error: upstreamError };
const ZIP = Buffer.concat([Buffer.from([0x50, 0x4b, 0x03, 0x04]), Buffer.from("rest of the archive")]);

/**
 * A ZIP-shaped buffer whose local file headers carry `names`, which is what the package check reads
 * to tell a real depot package from a provider's "I do not have this app" answer.
 */
function zipWith(names: string[], payload = "content"): Buffer {
  const parts: Buffer[] = [];
  for (const name of names) {
    const header = Buffer.alloc(30);
    header.writeUInt32LE(0x04034b50, 0);
    header.writeUInt16LE(Buffer.byteLength(name), 26);
    parts.push(header, Buffer.from(name), Buffer.from(payload));
  }
  return Buffer.concat(parts);
}

/** What a provider with the app returns: the unlock plus at least one depot manifest. */
const PACKAGE = zipWith(["70.lua", "71_8765.manifest"]);
/** What a provider without it can return instead: a ZIP holding nothing but the unlock. */
const LUA_ONLY_PACKAGE = zipWith(["70.lua"]);

function raw(body: Buffer | string, contentType: string, chunkSize = 2): RawStream {
  const bytes = Buffer.from(body);
  const chunks: Buffer[] = [];
  for (let offset = 0; offset < bytes.length; offset += chunkSize) chunks.push(bytes.subarray(offset, offset + chunkSize));
  return { stream: Readable.from(chunks), contentLength: bytes.length, contentType };
}

async function collect(stream: Readable): Promise<Buffer> {
  const chunks: Buffer[] = [];
  for await (const chunk of stream) chunks.push(Buffer.from(chunk as Uint8Array));
  return Buffer.concat(chunks);
}

async function serve(listener: RequestListener): Promise<{ server: Server; base: string }> {
  const server = createServer(listener);
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const address = server.address();
  assert.ok(address && typeof address !== "string");
  return { server, base: `http://127.0.0.1:${address.port}` };
}

async function stop(...servers: Server[]): Promise<void> {
  for (const server of servers) {
    server.closeAllConnections();
    await new Promise<void>((resolve) => server.close(() => resolve()));
  }
}

test("a Lua is recognised anywhere in the body, but an error page is not", () => {
  const header = "-- Downloaded using DepotBox - https://depotbox.org/\n".repeat(8);
  assert.ok(header.length > 256);
  assert.equal(looksLikeLua(`${header}addappid(70, 1, "00")\n`), true);
  assert.equal(looksLikeLua("setManifestid(1, \"2\")"), true);
  assert.equal(looksLikeLua("<html><body>addappid(70)</body></html>"), false);
  assert.equal(looksLikeLua('{"error":"addappid(70)"}'), false);
  assert.equal(looksLikeLua("print('addappid(70)')"), false);
});

test("a provider without tags keeps the tags a lower-priority provider had", async () => {
  const source = new MergedGamelistSource(
    [
      { name: "depotbox", source: { fetchGamelist: async () => '{"success":true,"games":[{"appid":1,"name":"Game"}]}' } },
      { name: "steamtools", source: { fetchGamelist: async () => '{"games":[{"appid":1,"name":"Old","tags":["nsfw:gore"]},{"appid":2,"name":"Other"}]}' } },
    ],
    log,
  );
  const games = await source.fetchMerged();
  assert.deepEqual(games.find((game) => game.appid === 1), { appid: 1, name: "Game", tags: ["nsfw:gore"] });
  assert.equal(games.length, 2);

  const failing = new MergedGamelistSource(
    [{ name: "depotbox", source: { fetchGamelist: async () => '{"success":false,"games":[]}' } }],
    log,
  );
  await assert.rejects(failing.fetchMerged());
});

test("a rate-limited provider is skipped until its limit resets", async () => {
  const calls = { busy: 0, spare: 0 };
  const lua = new MergedLuaSource(
    [
      {
        name: "busy",
        source: {
          fetchLua: async () => {
            calls.busy += 1;
            throw new UpstreamError(429, "rate limited", 60);
          },
        },
      },
      {
        name: "spare",
        source: {
          fetchLua: async (appid) => {
            calls.spare += 1;
            return { appid, body: `addappid(${appid})`, contentType: "text/plain" };
          },
        },
      },
    ],
    log,
    new ProviderCooldown(),
  );
  await lua.fetchLua("70");
  await lua.fetchLua("70");
  assert.deepEqual(calls, { busy: 1, spare: 2 });
});

test("a missing Lua does not hide a real upstream error", async () => {
  const lua = new MergedLuaSource(
    [
      { name: "down", source: { fetchLua: async () => { throw new UpstreamError(503, "down"); } } },
      { name: "empty", source: { fetchLua: async (appid) => ({ appid, body: "-- nothing here", contentType: "text/plain" }) } },
    ],
    log,
  );
  await assert.rejects(lua.fetchLua("70"), (error) => error instanceof UpstreamError && error.status === 503);
});

test("only a real ZIP archive passes the package check, whole and within its size", async () => {
  assert.deepEqual(await collect(await requireZip(raw(ZIP, "application/zip"), "fixture")), ZIP);
  assert.deepEqual(await collect(await requireZip(raw(ZIP, "application/octet-stream", 1), "fixture")), ZIP);
  const refused = (error: unknown) => error instanceof UpstreamError && error.status === 502;
  await assert.rejects(requireZip(raw("<html>Just a moment...</html>", "text/html"), "fixture"), refused);
  await assert.rejects(requireZip(raw('{"success":false}', "application/json"), "fixture"), refused);
  await assert.rejects(requireZip(raw("not a zip at all", "application/zip"), "fixture"), refused);
  await assert.rejects(requireZip(raw("", "application/zip"), "fixture"), refused);
  const oversized = await requireZip({ ...raw(ZIP, "application/zip"), contentLength: null }, "fixture", 8);
  await assert.rejects(collect(oversized), refused);
});

test("a package holding only the lua counts as not having the app", async () => {
  // Seen in production: DepotBox answers 200 with a 281-byte ZIP carrying just `<appid>.lua`. It
  // passes every other check, so it used to be cached for a day — and the provider that had the
  // real manifests was never asked.
  const dir = await mkdtemp(join(tmpdir(), "drydock-depot-"));
  const app = Fastify();
  try {
    const upstreams = {
      depotbox: { downloadDepotPackage: async () => raw(LUA_ONLY_PACKAGE, "application/zip") },
      steamtools: { downloadManifestZip: async () => raw(PACKAGE, "application/zip") },
      ryu: { downloadDepotPackage: async () => raw(PACKAGE, "application/zip") },
    } as unknown as DepotUpstreams;
    const cache = new FileCache(dir, 60_000, log);
    registerDepotRoutes(app, upstreams, ["depotbox", "steamtools"], cache, async () => {}, new ProviderCooldown());
    const response = await app.inject({ url: "/v1/depot/package/70" });
    assert.equal(response.statusCode, 200);
    assert.equal(response.headers["x-depot-source"], "steamtools");
    assert.deepEqual(response.rawPayload, PACKAGE);

    // And a lua-only answer from everyone is an error, not a cached dead end.
    const nobody = Fastify();
    const onlyLua = {
      depotbox: { downloadDepotPackage: async () => raw(LUA_ONLY_PACKAGE, "application/zip") },
      steamtools: { downloadManifestZip: async () => raw(LUA_ONLY_PACKAGE, "application/zip") },
      ryu: { downloadDepotPackage: async () => raw(LUA_ONLY_PACKAGE, "application/zip") },
    } as unknown as DepotUpstreams;
    registerDepotRoutes(nobody, onlyLua, ["depotbox"], cache, async () => {}, new ProviderCooldown());
    const refused = await nobody.inject({ url: "/v1/depot/package/71" });
    assert.equal(refused.statusCode, 502);
    await nobody.close();
  } finally {
    await app.close();
    await rm(dir, { recursive: true, force: true });
  }
});

test("the depot route moves past a provider that answers with a web page", async () => {
  const dir = await mkdtemp(join(tmpdir(), "drydock-depot-"));
  const app = Fastify();
  try {
    const upstreams = {
      depotbox: { downloadDepotPackage: async () => raw("<html>maintenance</html>", "text/html") },
      steamtools: { downloadManifestZip: async () => raw(PACKAGE, "application/zip") },
      ryu: { downloadDepotPackage: async () => raw(PACKAGE, "application/zip") },
    } as unknown as DepotUpstreams;
    const cache = new FileCache(dir, 60_000, log);
    registerDepotRoutes(app, upstreams, ["depotbox", "steamtools"], cache, async () => {}, new ProviderCooldown());
    const response = await app.inject({ url: "/v1/depot/package/70" });
    assert.equal(response.statusCode, 200);
    assert.equal(response.headers["x-depot-source"], "steamtools");
    assert.deepEqual(response.rawPayload, PACKAGE);
  } finally {
    await app.close();
    await rm(dir, { recursive: true, force: true });
  }
});

test("credentials never follow a redirect to another host", async () => {
  const seen: IncomingHttpHeaders[] = [];
  const other = await serve((req, res) => {
    seen.push(req.headers);
    res.end("ok");
  });
  const origin = await serve((req, res) => {
    if (req.url === "/away") {
      res.writeHead(302, { location: `${other.base}/landed` });
      res.end();
    } else if (req.url === "/here") {
      res.writeHead(302, { location: "/landed" });
      res.end();
    } else {
      seen.push(req.headers);
      res.end("ok");
    }
  });
  try {
    const headers = { "x-api-key": "secret", "user-agent": "drydock-proxy/1.0" };
    assert.equal(await (await fetchWithDeadline(`${origin.base}/away`, headers, 5000, TEST)).text(), "ok");
    assert.equal(seen[0]?.["x-api-key"], undefined, "the key must not reach another host");
    assert.equal(seen[0]?.["user-agent"], "drydock-proxy/1.0");
    assert.equal(await (await fetchWithDeadline(`${origin.base}/here`, headers, 5000, TEST)).text(), "ok");
    assert.equal(seen[1]?.["x-api-key"], "secret", "a same-origin redirect keeps it");
  } finally {
    await stop(origin.server, other.server);
  }
});

test("a 429 carries the wait the provider asked for", async () => {
  const limited = await serve((_req, res) => {
    res.writeHead(429, { "retry-after": "42" });
    res.end("slow down");
  });
  try {
    await assert.rejects(
      fetchWithDeadline(limited.base, {}, 5000, TEST),
      (error) => error instanceof UpstreamError && error.status === 429 && error.retryAfterSeconds === 42,
    );
  } finally {
    await stop(limited.server);
  }
});

test("DepotBox deadlines honor existing overrides and the long-request dispatcher works", async () => {
  const previous = process.env;
  const { server, base } = await serve((_req, res) => res.end("test"));
  try {
    process.env = { ...previous, PROVIDER_SOURCES: "depotbox", DEPOTBOX_API_KEY: "fixture", DRYDOCK_HMAC_SECRET: "fixture" };
    delete process.env.DEPOT_PACKAGE_TIMEOUT_MS;
    delete process.env.DEPOTBOX_PACKAGE_TIMEOUT_MS;
    delete process.env.DEPOTBOX_LUA_TIMEOUT_MS;
    const defaults = loadConfig();
    assert.equal(defaults.depotboxPackageTimeoutMs, 900_000);
    assert.equal(defaults.depotboxLuaTimeoutMs, 300_000);
    assert.equal(defaults.depotPackageTimeoutMs, 300_000);
    const response = await fetchWithDeadline(base, {}, defaults.depotboxPackageTimeoutMs, TEST);
    assert.equal(await readBody(response.text(), TEST, response), "test");
    process.env.DEPOT_PACKAGE_TIMEOUT_MS = "42000";
    assert.equal(loadConfig().depotboxPackageTimeoutMs, 42000);
    process.env.DEPOTBOX_PACKAGE_TIMEOUT_MS = "84000";
    assert.equal(loadConfig().depotboxPackageTimeoutMs, 84000);
    assert.equal(loadConfig().depotPackageTimeoutMs, 42000);
  } finally {
    process.env = previous;
    await stop(server);
  }
});

test("Ryu types survive higher-priority listings without duplicate tags or lost filters", async () => {
  const { server, base } = await serve((_req, res) => res.end(JSON.stringify([
    null, { appid: "1", name: "old", type: "dLc", tags: ["tag:action"] },
    { appid: "2", name: "demo", type: "Demo", tags: ["tag:demo"] },
    { appid: "3", name: "hidden", type: "Tool", tags: ["nsfw:gore"] },
    { appid: "4", name: "other", type: "untrusted" },
  ])));
  try {
    const ryu = new RyuClient({ ryuBase: base, gamelistTimeoutMs: 5000 } as Config);
    const top = { fetchGamelist: async () => JSON.stringify({ games: [{ appid: 1, name: "new" }] }) };
    const games = await new MergedGamelistSource([{ name: "depotbox", source: top }, { name: "ryu", source: ryu }], log).fetchMerged();
    assert.deepEqual(compactEntries(games, true), [
      { appid: 1, name: "new", tags: ["action", "DLC"] },
      { appid: 2, name: "demo", tags: ["demo"] },
      { appid: 4, name: "other", tags: [] },
    ]);
  } finally {
    await stop(server);
  }
});

test("an enabled provider cannot boot with the placeholder credential", () => {
  const names = ["PROVIDER_SOURCES", "DEPOTBOX_API_KEY", "DRYDOCK_HMAC_SECRET"] as const;
  const previous = Object.fromEntries(names.map((name) => [name, process.env[name]]));
  try {
    process.env.PROVIDER_SOURCES = "depotbox";
    process.env.DRYDOCK_HMAC_SECRET = "fixture";
    process.env.DEPOTBOX_API_KEY = "your_depotbox_api_key";
    assert.throws(loadConfig, /placeholder/);
    process.env.DEPOTBOX_API_KEY = "a-real-looking-key";
    assert.equal(loadConfig().depotboxApiKey, "a-real-looking-key");
  } finally {
    for (const name of names) {
      if (previous[name] === undefined) delete process.env[name];
      else process.env[name] = previous[name];
    }
  }
});

test("a streamed depot package body is fully cached", async () => {
  const dir = await mkdtemp(join(tmpdir(), "drydock-cache-"));
  try {
    const cache = new FileCache(dir, 60_000, log);
    const stream = await requireZip(raw(ZIP, "application/zip", 3), "fixture");
    const hit = await cache.put("depot:70", stream, "application/zip");
    const sink: Buffer[] = [];
    await pipeline(
      hit.stream(),
      new Writable({
        write(chunk: Buffer, _encoding, done) {
          sink.push(chunk);
          done();
        },
      }),
    );
    assert.deepEqual(Buffer.concat(sink), ZIP);
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});

test("retryAfterSeconds handles Unix epoch reset, HTTP-date, and caps long waits", () => {
  const futureEpoch = String(Math.floor(Date.now() / 1000) + 120);
  const epochWait = retryAfterSeconds(new Headers({ "x-ratelimit-reset": futureEpoch }));
  assert.ok(epochWait !== undefined && epochWait >= 115 && epochWait <= 125, `epochWait=${epochWait}`);

  const farFutureEpoch = String(Math.floor(Date.now() / 1000) + 10_000);
  assert.equal(retryAfterSeconds(new Headers({ "x-ratelimit-reset": farFutureEpoch })), 900);

  const futureDate = new Date(Date.now() + 30_000).toUTCString();
  const dateWait = retryAfterSeconds(new Headers({ "retry-after": futureDate }));
  assert.ok(dateWait !== undefined && dateWait >= 25 && dateWait <= 35, `dateWait=${dateWait}`);
});

test("fetchWithDeadline clears its deadline timer on errors and completed body reads", async () => {
  const ok = await serve((req, res) => {
    if (req.url === "/429") {
      res.writeHead(429, { "retry-after": "5" });
      res.end("slow");
    } else {
      res.writeHead(200);
      res.end("done");
    }
  });
  const realSetTimeout = globalThis.setTimeout;
  const realClearTimeout = globalThis.clearTimeout;
  let active = 0;
  const tracked = new Set<unknown>();
  globalThis.setTimeout = ((fn: (...args: unknown[]) => void, ms?: number, ...args: unknown[]) => {
    const id = realSetTimeout(fn, ms, ...args);
    if (ms === 60_000) {
      tracked.add(id);
      active += 1;
    }
    return id;
  }) as typeof setTimeout;
  globalThis.clearTimeout = ((id?: ReturnType<typeof setTimeout>) => {
    if (id !== undefined && tracked.delete(id)) active -= 1;
    return realClearTimeout(id);
  }) as typeof clearTimeout;
  try {
    const res1 = await fetchWithDeadline(`${ok.base}/ok`, {}, 60_000, TEST);
    assert.equal(await readBody(res1.text(), TEST, res1), "done");
    assert.equal(active, 0, "timer cleared after readBody");

    const res2 = await fetchWithDeadline(`${ok.base}/ok`, {}, 60_000, TEST);
    await releaseResponse(res2);
    assert.equal(active, 0, "timer cleared after releaseResponse");

    await assert.rejects(fetchWithDeadline(`${ok.base}/429`, {}, 60_000, TEST));
    assert.equal(active, 0, "timer cleared on 429 throw");
  } finally {
    globalThis.setTimeout = realSetTimeout;
    globalThis.clearTimeout = realClearTimeout;
    await stop(ok.server);
  }
});

test("fetchWithDeadline rejects invalid, downgraded, and public-to-private SSRF redirects", async () => {
  const previousFetch = globalThis.fetch;
  let nextStatus = 302;
  let nextLocation: string | null = null;
  globalThis.fetch = async () => {
    const headers = new Headers();
    if (nextLocation !== null) headers.set("location", nextLocation);
    return new Response("redirecting", { status: nextStatus, headers });
  };
  try {
    for (const badLocation of [
      "http://[invalid-host",
      "http://cdn.example/downgrade",
      "ftp://cdn.example/file",
      "https://127.0.0.1/secret",
      "http://169.254.169.254/latest/meta-data",
      "https://[::ffff:127.0.0.1]/admin",
      "https://localhost/admin",
    ]) {
      nextStatus = 302;
      nextLocation = badLocation;
      await assert.rejects(fetchWithDeadline("https://cdn.example/start", {}, 5_000, TEST), UpstreamError);
    }

    nextStatus = 300;
    nextLocation = "https://127.0.0.1/should-not-follow";
    const choice = await fetchWithDeadline("https://cdn.example/start", {}, 5_000, TEST);
    assert.equal(choice.status, 300);
    await releaseResponse(choice);
  } finally {
    globalThis.fetch = previousFetch;
  }
});

test("DenuvoFixesCache awaits launcher verdicts and LauncherIndex queues concurrent checks", async () => {
  const dir = await mkdtemp(join(tmpdir(), "drydock-launcher-ready-"));
  try {
    const file = join(dir, "fix-launchers.json");
    const now = Date.now();
    await writeFile(
      file,
      JSON.stringify({
        "100": { launcher: null, checkedAt: now },
        "200": { launcher: "ubisoft", checkedAt: now },
      }),
    );
    const checked: number[] = [];
    const launchers = new LauncherIndex({
      blocked: ["ubisoft"],
      file,
      spacingMs: 0,
      fetchFacts: async (appid) => {
        checked.push(appid);
        await new Promise((resolve) => setTimeout(resolve, 10));
        return {};
      },
      log,
    });
    const github = {
      listDirectory: async () => [
        { type: "file", name: "100.lua", path: "Files/fix/100.lua", size: 10, sha: "a" },
        { type: "file", name: "100.zip", path: "Files/fix/100.zip", size: 10, sha: "b" },
        { type: "file", name: "200.lua", path: "Files/fix/200.lua", size: 10, sha: "c" },
        { type: "file", name: "200.zip", path: "Files/fix/200.zip", size: 10, sha: "d" },
      ],
    } as never;
    const fixesCache = new DenuvoFixesCache(
      { fixDirectory: "Files/fix", fixesManifestTtlSeconds: 300 } as Config,
      github,
      log,
      launchers,
    );
    const fixes = await fixesCache.getFixes();
    assert.deepEqual(
      fixes.map((fix) => fix.appid),
      [100],
    );

    const firstPass = launchers.check([300]);
    const queuedPass = launchers.check([301]);
    await Promise.all([firstPass, queuedPass]);
    assert.ok(checked.includes(300) && checked.includes(301), `checked=${checked.join(",")}`);
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});

test("MergedGamelistSource uses fetchGames directly when available", async () => {
  let fetchGamelistCalls = 0;
  let fetchGamesCalls = 0;
  const merged = new MergedGamelistSource(
    [
      {
        name: "ryu",
        source: {
          fetchGames: async () => {
            fetchGamesCalls += 1;
            return [{ appid: 730, name: "Counter-Strike 2", tags: ["FPS"] }];
          },
          fetchGamelist: async () => {
            fetchGamelistCalls += 1;
            return JSON.stringify({ games: [] });
          },
        },
      },
    ],
    log,
  );

  const json = await merged.fetchGamelist();
  const parsed = JSON.parse(json) as { games: Array<{ appid: number; name: string; tags: string[] }> };
  assert.equal(fetchGamesCalls, 1);
  assert.equal(fetchGamelistCalls, 0);
  assert.deepEqual(parsed.games, [{ appid: 730, name: "Counter-Strike 2", tags: ["FPS"] }]);
});

test("requireZip assembles multi-chunk headers cleanly before inspecting entries", async () => {
  const archive = zipWith(["100.lua", "100_1.manifest"]);
  const smallChunks = [archive.subarray(0, 2), archive.subarray(2, 10), archive.subarray(10)];
  const stream = Readable.from(smallChunks);
  const checked = await requireZip(
    { stream, contentLength: archive.length, contentType: "application/zip" },
    "TestProvider",
    1024,
    true,
  );
  const collected: Buffer[] = [];
  await pipeline(
    checked,
    new Writable({
      write(chunk, _enc, cb) {
        collected.push(Buffer.from(chunk as Uint8Array));
        cb();
      },
    }),
  );
  assert.deepEqual(Buffer.concat(collected), archive);
});

test("package cache preserves origin and never replays an expired response after a failed refresh", async () => {
  const dir = await mkdtemp(join(tmpdir(), "drydock-age-"));
  const app = Fastify();
  try {
    let calls = 0;
    const upstreams = {
      depotbox: { downloadDepotPackage: async () => {
        if (++calls > 1) throw new UpstreamError(502, "unavailable");
        return raw(PACKAGE, "application/zip");
      } },
    } as unknown as DepotUpstreams;
    const cache = new FileCache(dir, 86_400_000, log);
    registerDepotRoutes(app, upstreams, ["depotbox"], cache, async () => {}, new ProviderCooldown());
    const get = () => app.inject({ url: "/v1/depot/package/70" });
    const first = await Promise.all([get(), get()]);
    for (const response of first) {
      assert.equal(response.statusCode, 200);
      assert.equal(response.headers["x-depot-source"], "depotbox");
    }
    const cached = await get();
    assert.equal(cached.headers["x-cache"], "HIT");
    assert.equal(cached.headers["x-depot-source"], "depotbox");
    assert.equal(calls, 1);
    const { createHash } = await import("node:crypto");
    const { readFile } = await import("node:fs/promises");
    const meta = join(dir, "filecache", createHash("sha1").update("depot:70").digest("hex") + ".json");
    await writeFile(meta, JSON.stringify({ ...JSON.parse(await readFile(meta, "utf8")), storedAt: Date.now() - 360_000 }));
    assert.ok(await cache.get("depot:70"));
    assert.equal((await get()).statusCode, 502);
    assert.equal(calls, 2);
  } finally {
    await app.close();
    await rm(dir, { recursive: true, force: true });
  }
});
