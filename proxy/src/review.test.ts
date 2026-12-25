import assert from "node:assert/strict";
import test from "node:test";
import { mkdtemp, rm, readdir, writeFile, mkdir } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { PassThrough, Readable, Writable } from "node:stream";
import { pipeline } from "node:stream/promises";
import { createServer, type Server } from "node:http";
import { createHash, createHmac } from "node:crypto";
import { crc32, deflateRawSync, gzipSync } from "node:zlib";
import Fastify, { type FastifyBaseLogger } from "fastify";
import { isValidAppId } from "./appId.js";
import { FileCache } from "./fileCache.js";
import { MergedGamelistSource } from "./merged.js";
import { GamelistCache } from "./gamelistCache.js";
import { ProviderIndex, buildListing } from "./providerIndex.js";
import { readZipEntries } from "./zipLua.js";
import { SteamToolsClient, UpstreamError } from "./upstream.js";
import { DepotBoxClient } from "./depotbox.js";
import { GitHubClient } from "./github.js";
import { loadConfig, type Config } from "./config.js";
import { createAuthHook } from "./auth.js";
import { buildSigningString, NonceStore, verifyHmac } from "./hmac.js";
import { registerGamelistRoute } from "./routes/gamelist.js";
import { registerLuaRoute } from "./routes/lua.js";
import { ServiceCache } from "./serviceCache.js";
import { TtlCache } from "./ttlCache.js";

const log = { info() {}, warn() {}, error() {} } as unknown as FastifyBaseLogger;

test("HMAC matches the Rust known-answer vector", () => {
  const message = buildSigningString("GET", "/v1/lua/730", "1700000000", "abc123def4567890");
  assert.equal(createHmac("sha256", "test-secret").update(message).digest("base64"), "l+/pk0jM9UXgbgGYkAfnE+IS3yJ51BvqxMv8MMoY5cs=");
});

test("HMAC enforces timestamps, query binding and rotated secrets", () => {
  const timestamp=String(Math.floor(Date.now()/1000));
  const nonce="rotation-fixture-0123";
  const signature=createHmac("sha256","previous").update(buildSigningString("GET","/v1/lua/1?x=1",timestamp,nonce)).digest("base64");
  const request={method:"GET",url:"/v1/lua/1?x=1",headers:{"x-drydock-timestamp":timestamp,"x-drydock-nonce":nonce,"x-drydock-signature":signature}};
  const options={secrets:["current","previous"],windowSeconds:60,nonceStore:new NonceStore(60)};
  assert.equal(verifyHmac({...request,url:"/v1/lua/1?x=2"} as never,options).ok,false);
  assert.equal(verifyHmac({...request,headers:{...request.headers,"x-drydock-timestamp":"0"}} as never,options).ok,false);
  assert.equal(verifyHmac(request as never,options).ok,true);
});

test("sweep preserves a currently streamed cache file", async () => {
  const dir = await mkdtemp(join(tmpdir(), "drydock-cache-"));
  try {
    const cache = new FileCache(dir, 1000, log);
    const stream = new PassThrough();
    const writing = cache.put("active", stream, "application/zip");
    stream.write("begin");
    for (let n = 0; n < 100; n++) {
      if ((await readdir(join(dir, "filecache")).catch(() => [])).some(name => name.endsWith(".tmp"))) break;
      await new Promise(resolve => setTimeout(resolve, 5));
    }
    await cache.sweep();
    stream.end("end");
    assert.equal((await writing).contentLength, 8);
    assert.ok(await cache.get("active"));
  } finally { await rm(dir, { recursive: true, force: true }); }
});

test("invalid provider body cannot replace a good snapshot", async () => {
  const dir = await mkdtemp(join(tmpdir(), "drydock-catalog-"));
  try {
    let body = JSON.stringify({games:[{appid:1,name:"Game"}]});
    const source = new MergedGamelistSource([{name:"fixture",source:{fetchGamelist:async()=>body}}],log);
    const cache = new GamelistCache({dataDir:dir,filterNsfw:false} as Config,source,log);
    await cache.refresh();
    const original = cache.current;
    for (const invalid of ["<html>Maintenance</html>", '{"error":"offline"}', '{"games":[]}', '{"games":[{"appid":2}]}']) {
      body = invalid;
      await assert.rejects(cache.refresh());
      assert.equal(cache.current, original);
    }
  } finally { await rm(dir, {recursive:true,force:true}); }
});

// A local upstream that sends its headers and the start of a body, then stalls.
async function stallingServer(firstBytes: string): Promise<{ server: Server; base: string }> {
  const server = createServer((_req,res) => { res.writeHead(200); res.write(firstBytes); });
  await new Promise<void>(resolve => server.listen(0,"127.0.0.1",resolve));
  const address = server.address();
  assert.ok(address && typeof address !== "string");
  return { server, base: `http://127.0.0.1:${address.port}` };
}

async function stop(server: Server): Promise<void> {
  server.closeAllConnections();
  await new Promise<void>(resolve=>server.close(()=>resolve()));
}

const timedOut = (error: unknown) => error instanceof UpstreamError && error.status === 504;

// Without the deadline undici's own body timeout would still end the request, minutes later.
test("deadline aborts body after headers have arrived", { timeout: 5000 }, async () => {
  const { server, base } = await stallingServer('{"games":[');
  try {
    const client = new SteamToolsClient({upstreamBase:base,upstreamApiKey:"test",gamelistTimeoutMs:150} as Config);
    const started = Date.now();
    await assert.rejects(client.fetchGamelist(), timedOut);
    assert.ok(Date.now() - started < 2000, "the deadline ended the request");
  } finally { await stop(server); }
});

test("a depot package that stalls mid-body fails as a timeout", { timeout: 5000 }, async () => {
  const { server, base } = await stallingServer("PK");
  try {
    const client = new DepotBoxClient({depotboxBase:base,depotboxApiKey:"test",depotboxPackageTimeoutMs:150} as Config);
    const raw = await client.downloadDepotPackage("1");
    const sink = new Writable({ write(_chunk, _encoding, done) { done(); } });
    await assert.rejects(pipeline(raw.stream, sink), timedOut);
  } finally { await stop(server); }
});

test("invalid REQUIRE_AUTH cannot silently disable protection", () => {
  const old = process.env.REQUIRE_AUTH;
  try { process.env.REQUIRE_AUTH="ture"; assert.throws(loadConfig, /Invalid boolean for REQUIRE_AUTH/); }
  finally { if(old===undefined) delete process.env.REQUIRE_AUTH; else process.env.REQUIRE_AUTH=old; }
});

test("a streamed GitHub download outlives the request deadline", async () => {
  const previous = globalThis.fetch;
  globalThis.fetch = async (_url, init) => {
    const signal = init?.signal;
    let sent = 0;
    // Three chunks 60 ms apart: longer in total than the 100 ms deadline, as a large fix part read at
    // the client's pace would be.
    const body = new ReadableStream<Uint8Array>({
      async pull(controller) {
        await new Promise((resolve) => setTimeout(resolve, 60));
        if (signal?.aborted) return controller.error(signal.reason);
        if (sent === 3) return controller.close();
        sent += 1;
        controller.enqueue(new Uint8Array([sent]));
      },
    });
    return new Response(body);
  };
  try {
    const client = new GitHubClient({githubToken:"",githubOwner:"fixture",githubRepo:"fixture",githubBranch:"main",upstreamTimeoutMs:100} as Config);
    const raw = await client.openRawStream("fix/1.zip.001");
    const chunks: Buffer[] = [];
    for await (const chunk of raw.stream) chunks.push(chunk as Buffer);
    assert.equal(Buffer.concat(chunks).length, 3);
  } finally { globalThis.fetch=previous; }
});

test("GitHub public access omits empty credentials", async () => {
  const previous = globalThis.fetch;
  let authorization: string | null = null;
  globalThis.fetch = async (_url, init) => {
    authorization = new Headers(init?.headers).get("authorization");
    return new Response("[]");
  };
  try {
    await new GitHubClient({githubToken:"",githubOwner:"fixture",githubRepo:"fixture",githubBranch:"main",upstreamTimeoutMs:1000} as Config).listDirectory("files");
    assert.equal(authorization,null);
  } finally { globalThis.fetch=previous; }
});

test("auth rejects missing/bad signatures and replay before reaching handler", async () => {
  const app = Fastify();
  const secret="fixture-secret";
  let called=0;
  app.get("/protected",{preHandler:createAuthHook({requireAuth:true,hmacSecrets:[secret],hmacWindowSeconds:60} as Config)},async()=>{called++;return {ok:true};});
  try {
    assert.equal((await app.inject({url:"/protected"})).statusCode,401);
    const timestamp=String(Math.floor(Date.now()/1000)), nonce="0123456789abcdef";
    const canonical=`GET\n/protected\n${timestamp}\n${nonce}`;
    const headers={"x-drydock-timestamp":timestamp,"x-drydock-nonce":nonce,"x-drydock-signature":createHmac("sha256",secret).update(canonical).digest("base64")};
    assert.equal((await app.inject({url:"/protected",headers:{...headers,"x-drydock-signature":"bad"}})).statusCode,401);
    assert.equal((await app.inject({url:"/protected",headers})).statusCode,200);
    assert.equal((await app.inject({url:"/protected",headers})).statusCode,401);
    assert.equal(called,1);
  } finally { await app.close(); }
});

test("/v1/gamelist sends private Cache-Control, Vary, and handles weak/list If-None-Match", async () => {
  const dir = await mkdtemp(join(tmpdir(), "drydock-gamelist-route-"));
  const app = Fastify();
  try {
    const source = new MergedGamelistSource(
      [{ name: "fixture", source: { fetchGamelist: async () => JSON.stringify({ games: [{ appid: 730, name: "CS2" }] }) } }],
      log,
    );
    const cache = new GamelistCache({ dataDir: dir, filterNsfw: false } as Config, source, log);
    await cache.refresh();
    const etag = cache.current?.etag ?? "";
    assert.ok(etag.length > 0);

    registerGamelistRoute(
      app,
      { globalRateMax: 60, globalRateWindowSeconds: 60 } as Config,
      cache,
      async () => {},
    );

    const res200 = await app.inject({ url: "/v1/gamelist" });
    assert.equal(res200.statusCode, 200);
    assert.equal(res200.headers["cache-control"], "private, max-age=300");
    assert.equal(res200.headers["vary"], "Accept-Encoding");

    const resWeak304 = await app.inject({
      url: "/v1/gamelist",
      headers: { "if-none-match": `W/"other", W/${etag}` },
    });
    assert.equal(resWeak304.statusCode, 304);
    assert.equal(resWeak304.headers["cache-control"], "private, max-age=300");
    assert.equal(resWeak304.headers["vary"], "Accept-Encoding");
  } finally {
    await app.close();
    await rm(dir, { recursive: true, force: true });
  }
});

test("verifyHmac rejects trailing non-digits in timestamp and NonceStore enforces cap", () => {
  const now = Math.floor(Date.now() / 1000);
  const store = new NonceStore(60, 2);
  try {
    const timestamp = `${now}abc`;
    const nonce = "0123456789abcdef";
    const signature = createHmac("sha256", "s")
      .update(buildSigningString("GET", "/v1/lua/1", timestamp, nonce))
      .digest("base64");
    const result = verifyHmac(
      {
        method: "GET",
        url: "/v1/lua/1",
        headers: {
          "x-drydock-timestamp": timestamp,
          "x-drydock-nonce": nonce,
          "x-drydock-signature": signature,
        },
      } as never,
      { secrets: ["s"], windowSeconds: 60, nonceStore: store },
    );
    assert.deepEqual(result, { ok: false, reason: "invalid_timestamp" });

    assert.equal(store.remember("nonce-1", now), true);
    assert.equal(store.remember("nonce-2", now), true);
    assert.equal(store.remember("nonce-3", now), false, "store refuses once cap is reached");
    assert.equal(store.size, 2);
  } finally {
    store.stop();
  }
});

test("FileCache ttl=0 cleans one-shot temp files and sweep drops orphans and excess bytes", async () => {
  const dir = await mkdtemp(join(tmpdir(), "drydock-fc-hardening-"));
  try {
    const uncached = new FileCache(dir, 0, log);
    const hit = await uncached.put("k", Readable.from(["payload"]), "text/plain");
    const sink: Buffer[] = [];
    await pipeline(
      hit.stream(),
      new Writable({
        write(chunk: Buffer, _enc, done) {
          sink.push(chunk);
          done();
        },
      }),
    );
    assert.equal(Buffer.concat(sink).toString("utf8"), "payload");
    // Stream completion precedes the asynchronous unlink. Wait for the observable cleanup,
    // allowing a busy filesystem time to finish, rather than relying on a fixed 25 ms delay.
    const cleanupDeadline = performance.now() + 5_000;
    let remaining = await readdir(join(dir, "filecache"));
    while (remaining.length > 0 && performance.now() < cleanupDeadline) {
      await new Promise((resolve) => setTimeout(resolve, 10));
      remaining = await readdir(join(dir, "filecache"));
    }
    assert.deepEqual(remaining, [], "one-shot files are removed after the stream closes");

    // Orphan data file + budget eviction
    const cache = new FileCache(dir, 60_000, log, 10);
    await cache.put("first", Readable.from(["123456"]), "text/plain");
    await new Promise((resolve) => setTimeout(resolve, 10));
    await cache.put("second", Readable.from(["abcdef"]), "text/plain");
    await writeFile(join(dir, "filecache", "0000000000000000000000000000000000000000"), "orphan");

    const swept = await cache.sweep();
    assert.ok(swept.removed >= 2);
    assert.equal(await cache.get("first"), null, "oldest entry evicted to stay under maxBytes");
    assert.ok(await cache.get("second"), "newest entry kept within maxBytes");
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});

test("readZipEntries drops entries whose decompressed size exceeds 32 MiB", () => {
  const payload = Buffer.alloc(33 * 1024 * 1024);
  const compressed = deflateRawSync(payload);
  const crc = crc32(payload) >>> 0;
  const name = Buffer.from("bomb.lua");
  const local = Buffer.alloc(30);
  local.writeUInt32LE(0x04034b50, 0);
  local.writeUInt16LE(8, 8);
  local.writeUInt32LE(crc, 14);
  local.writeUInt32LE(compressed.length, 18);
  local.writeUInt32LE(payload.length, 22);
  local.writeUInt16LE(name.length, 26);

  const central = Buffer.alloc(46 + name.length);
  central.writeUInt32LE(0x02014b50, 0);
  central.writeUInt16LE(8, 10);
  central.writeUInt32LE(crc, 16);
  central.writeUInt32LE(compressed.length, 20);
  central.writeUInt32LE(payload.length, 24);
  central.writeUInt16LE(name.length, 28);
  name.copy(central, 46);

  const localTotalLength = local.length + name.length + compressed.length;
  const end = Buffer.alloc(22);
  end.writeUInt32LE(0x06054b50, 0);
  end.writeUInt16LE(1, 8);
  end.writeUInt16LE(1, 10);
  end.writeUInt32LE(central.length, 12);
  end.writeUInt32LE(localTotalLength, 16);

  const zip = Buffer.concat([local, name, compressed, central, end]);
  const entries = readZipEntries(zip);
  assert.ok(entries);
  assert.equal(entries[0]?.bytes, null);
});

test("loadConfig rejects placeholder secrets, non-positive bounds, and invalid AppIDs", () => {
  const keys = [
    "DRYDOCK_HMAC_SECRET",
    "RYU_AUTH_CODE",
    "PROVIDER_SOURCES",
    "GITHUB_TOKEN",
    "PORT",
    "GAMELIST_REFRESH_MINUTES",
    "REQUIRE_AUTH",
  ];
  const saved = Object.fromEntries(keys.map((k) => [k, process.env[k]]));
  try {
    process.env.PROVIDER_SOURCES = "ryu";
    process.env.RYU_AUTH_CODE = "real-ryu-code";
    process.env.DRYDOCK_HMAC_SECRET = "your_hmac_secret";
    assert.throws(loadConfig, /placeholder/);

    process.env.DRYDOCK_HMAC_SECRET = "real-hmac-secret";
    process.env.GITHUB_TOKEN = "github_pat_your_token";
    assert.throws(loadConfig, /placeholder/);

    delete process.env.GITHUB_TOKEN;
    process.env.PORT = "0";
    assert.throws(loadConfig, /PORT/);

    process.env.PORT = "8080abc";
    assert.throws(loadConfig, /PORT/);

    process.env.PORT = "8080";
    process.env.GAMELIST_REFRESH_MINUTES = "0";
    assert.throws(loadConfig, /GAMELIST_REFRESH_MINUTES/);

    process.env.GAMELIST_REFRESH_MINUTES = "60";
    assert.equal(loadConfig().fileCacheMaxMb, 2048);
  } finally {
    for (const k of keys) {
      if (saved[k] === undefined) delete process.env[k];
      else process.env[k] = saved[k];
    }
  }

  assert.equal(isValidAppId("730"), true);
  assert.equal(isValidAppId("2147483647"), true);
  assert.equal(isValidAppId("0"), false);
  assert.equal(isValidAppId("0730"), false);
  assert.equal(isValidAppId("2147483648"), false);
  assert.equal(isValidAppId("730x"), false);
});

test("GamelistCache rejects etag mismatch and ProviderIndex deduplicates and skips corrupt base64", async () => {
  const dir = await mkdtemp(join(tmpdir(), "drydock-gl-etag-"));
  try {
    const gzipBody = gzipSync(Buffer.from(JSON.stringify({ games: [{ appid: 1, name: "A" }] })));
    await mkdir(dir, { recursive: true });
    await writeFile(join(dir, "gamelist.json.gz"), gzipBody);
    await writeFile(
      join(dir, "gamelist.meta.json"),
      JSON.stringify({ etag: '"deadbeef"', count: 1, updatedAt: 100 }),
    );
    const cache = new GamelistCache(
      { dataDir: dir, filterNsfw: false, gamelistRefreshMinutes: 60 } as Config,
      {
        fetchGamelist: async () => {
          throw new Error("offline");
        },
      },
      log,
    );
    await cache.start();
    cache.stop();
    assert.equal(cache.current, null, "mismatched disk etag must not be served");

    const listing = buildListing("ryu", [
      { appid: 10, updated_date: "2026-01-01T00:00:00Z" },
      { appid: 10, updated_date: "2026-06-01T00:00:00Z" },
    ]);
    assert.ok(listing);
    assert.equal(listing.ids.length, 1);
    assert.equal(listing.updated?.[0], Math.floor(Date.parse("2026-06-01T00:00:00Z") / 1000));

    const indexPath = join(dir, "nested", "provider-index.json");
    await mkdir(join(dir, "nested"), { recursive: true });
    await writeFile(
      indexPath,
      JSON.stringify({
        ryu: { ids: "AA==", updated: null },
        depotbox: { ids: Buffer.from(new Uint32Array([42]).buffer).toString("base64"), updated: null },
      }),
    );
    const index = new ProviderIndex(indexPath, log);
    await index.load();
    assert.equal(index.lookup("ryu", 10), null);
    assert.deepEqual(index.lookup("depotbox", 42), { listed: true, updated: null });
    assert.equal(createHash("sha256").update(gzipBody).digest("hex").length, 64);
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});

test("registerLuaRoute coalesces concurrent cache misses into one upstream fetch", async () => {
  const app = Fastify();
  let upstreamCalls = 0;
  let releaseUpstream!: () => void;
  const gate = new Promise<void>((resolve) => {
    releaseUpstream = resolve;
  });

  const config = {
    luaRateMax: 100,
    luaRateWindowSeconds: 60,
    luaCacheTtlSeconds: 60,
  } as Config;

  registerLuaRoute(
    app,
    config,
    {
      names: () => ["ryu"],
      fetchLua: async (appid: string) => {
        upstreamCalls += 1;
        await gate;
        return { body: `addappid(${appid})\n`, contentType: "text/plain" };
      },
    },
    async () => {},
  );

  try {
    const first = app.inject({ method: "GET", url: "/v1/lua/730" });
    const second = app.inject({ method: "GET", url: "/v1/lua/730" });
    await new Promise((resolve) => setTimeout(resolve, 15));
    assert.equal(upstreamCalls, 1);
    releaseUpstream();

    const [resA, resB] = await Promise.all([first, second]);
    assert.equal(resA.statusCode, 200);
    assert.equal(resB.statusCode, 200);
    assert.equal(resA.headers["x-cache"], "MISS");
    assert.equal(resB.headers["x-cache"], "MISS");
    assert.equal(upstreamCalls, 1);

    const third = await app.inject({ method: "GET", url: "/v1/lua/730" });
    assert.equal(third.statusCode, 200);
    assert.equal(third.headers["x-cache"], "HIT");
    assert.equal(upstreamCalls, 1);
  } finally {
    await app.close();
  }
});

test("ServiceCache applies stale backoff after a failed refresh", async () => {
  let calls = 0;
  let shouldFail = false;
  const github = {
    listDirectory: async () => {
      calls += 1;
      if (shouldFail) throw new GitHubErrorShim();
      return [{ type: "file", name: "steamservice.dll", path: "Files/steam/steamservice.dll", sha: "abc", size: 123 }];
    },
    fetchRawText: async () => JSON.stringify({ version: "1.0.0" }),
  };
  class GitHubErrorShim extends Error {}

  const cache = new ServiceCache(
    {
      serviceDirectory: "Files/steam",
      serviceVersionPath: "Files/steam/version.json",
      serviceManifestTtlSeconds: 0,
    } as Config,
    github as never,
    log,
  );

  const first = await cache.getManifest();
  assert.equal(first.version, "1.0.0");
  assert.equal(calls, 1);

  shouldFail = true;
  const staleA = await cache.getManifest();
  assert.equal(staleA.version, "1.0.0");
  assert.equal(calls, 2);

  // Within the 30s stale backoff window, subsequent calls must not retry GitHub immediately.
  const staleB = await cache.getManifest();
  assert.equal(staleB.version, "1.0.0");
  assert.equal(calls, 2);
});

test("TtlCache coalesces concurrent loads and backs off on stale error", async () => {
  let calls = 0;
  let shouldFail = false;
  let release!: () => void;
  const gate = new Promise<void>((resolve) => {
    release = resolve;
  });

  const cache = new TtlCache<string>(
    async () => {
      calls += 1;
      if (calls === 1) await gate;
      if (shouldFail) throw new Error("upstream down");
      return { value: `v${calls}`, ttlMs: 0 };
    },
    () => {},
    5_000,
  );

  const first = cache.get();
  const second = cache.get();
  await new Promise((resolve) => setTimeout(resolve, 10));
  assert.equal(calls, 1);
  release();
  assert.deepEqual(await Promise.all([first, second]), ["v1", "v1"]);

  shouldFail = true;
  assert.equal(await cache.get(), "v1");
  assert.equal(calls, 2);
  assert.equal(await cache.get(), "v1");
  assert.equal(calls, 2, "stale backoff must shield upstream from immediate retries");
});
