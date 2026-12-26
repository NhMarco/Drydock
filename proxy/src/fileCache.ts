// A small disk-backed cache for user-facing upstream files (depot packages, magicfiles, emu
// binaries, …). Each entry is stored under `dataDir/filecache/<sha1(key)>` with a `.json` sidecar
// holding its content type and store time. Entries older than the TTL (24h) are treated as misses
// and refetched, so upstream APIs (Ryu/DepotBox/SteamTools/GitHub) are hit at most once per file
// per day. Values can be large (depot ZIPs), so nothing is held in memory — writes stream to a
// temp file and are atomically renamed into place.

import { createHash } from "node:crypto";
import { createReadStream, createWriteStream } from "node:fs";
import { mkdir, readdir, rename, rm, stat, readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { pipeline } from "node:stream/promises";
import { Readable } from "node:stream";
import type { FastifyBaseLogger } from "fastify";

interface Meta {
  provider?: string;
  contentType: string;
  storedAt: number;
  size: number;
}

export interface CacheHit {
  provider?: string;
  stream: () => Readable;
  contentType: string;
  contentLength: number;
  /** When it was stored (for logging, and to tell a copy from before this process started). */
  storedAt: number;
}

// Expired entries are deleted once they are this much older than the TTL. The grace period means a
// key that is still being requested regularly is refreshed in place rather than deleted and refetched.
const SWEEP_GRACE_FACTOR = 2;

// How often the background sweep runs once started.
const SWEEP_INTERVAL_MS = 60 * 60 * 1000;
const DEFAULT_MAX_BYTES = 2 * 1024 * 1024 * 1024;

export class FileCache {
  private readonly dir: string;
  private sweepTimer: NodeJS.Timeout | null = null;
  /** In-flight `put`s by key, so concurrent misses share one upstream fetch. */
  private readonly inFlight = new Map<string, Promise<CacheHit>>();
  private readonly activeTemps = new Set<string>();
  private maintenance: Promise<unknown> = Promise.resolve();

  private exclusive<T>(operation: () => Promise<T>): Promise<T> {
    const result = this.maintenance.then(operation, operation);
    this.maintenance = result.catch(() => {});
    return result;
  }

  constructor(
    dataDir: string,
    private readonly ttlMs: number,
    private readonly log: FastifyBaseLogger,
    private readonly maxBytes = DEFAULT_MAX_BYTES,
  ) {
    this.dir = join(dataDir, "filecache");
  }

  private paths(key: string): { data: string; meta: string } {
    const hash = createHash("sha1").update(key).digest("hex");
    return { data: join(this.dir, hash), meta: join(this.dir, `${hash}.json`) };
  }

  /**
   * Starts the periodic eviction sweep (and runs one immediately).
   *
   * Without this the cache only ever grew: an entry past its TTL counted as a miss but its file was
   * never removed, so every depot ZIP a user downloaded once and never asked for again stayed on disk
   * forever — a slow, guaranteed march to a full volume.
   */
  start(): void {
    if (this.sweepTimer) return;
    void this.sweep();
    this.sweepTimer = setInterval(() => void this.sweep(), SWEEP_INTERVAL_MS);
    this.sweepTimer.unref();
  }

  stop(): void {
    if (this.sweepTimer) clearInterval(this.sweepTimer);
    this.sweepTimer = null;
  }

  /** Deletes expired entries, orphaned files without metadata, and oldest entries past maxBytes. */
  async sweep(): Promise<{ removed: number; freedBytes: number }> {
    let removed = 0;
    let freedBytes = 0;
    const cutoff = this.ttlMs <= 0 ? Number.POSITIVE_INFINITY : Date.now() - this.ttlMs * SWEEP_GRACE_FACTOR;
    let names: string[];
    try {
      names = await readdir(this.dir);
    } catch {
      return { removed: 0, freedBytes: 0 }; // nothing cached yet
    }
    const surviving: { data: string; meta: string; size: number; storedAt: number }[] = [];
    for (const name of names) {
      if (!name.endsWith(".json")) continue; // data files are handled via their sidecar below
      const metaPath = join(this.dir, name);
      const outcome = await this.exclusive(() => this.sweepEntry(metaPath, cutoff));
      if (outcome.removed) {
        removed += 1;
        freedBytes += outcome.freedBytes;
      } else if (outcome.entry) {
        surviving.push(outcome.entry);
      }
    }
    const metaSet = new Set(names.filter((name) => name.endsWith(".json")));
    for (const name of names) {
      if (name.endsWith(".json") || name.endsWith(".tmp")) continue;
      if (metaSet.has(`${name}.json`)) continue;
      const dataPath = join(this.dir, name);
      const orphanFreed = await this.exclusive(() => this.removeOrphanData(dataPath, `${dataPath}.json`));
      if (orphanFreed !== null) {
        removed += 1;
        freedBytes += orphanFreed;
      }
    }
    if (this.maxBytes > 0) {
      let totalBytes = surviving.reduce((sum, entry) => sum + entry.size, 0);
      if (totalBytes > this.maxBytes) {
        surviving.sort((a, b) => a.storedAt - b.storedAt);
        for (const candidate of surviving) {
          if (totalBytes <= this.maxBytes) break;
          const evicted = await this.exclusive(() => this.evictIfUnchanged(candidate));
          if (evicted !== null) {
            totalBytes -= candidate.size;
            removed += 1;
            freedBytes += evicted;
          }
        }
      }
    }
    // Orphaned temp files from a crashed write.
    for (const name of names) {
      if (!name.endsWith(".tmp")) continue;
      const path = join(this.dir, name);
      if (!this.activeTemps.has(path)) await rm(path, { force: true }).catch(() => {});
    }
    if (removed > 0) {
      this.log.info({ removed, freedBytes }, "File cache sweep removed entries.");
    }
    return { removed, freedBytes };
  }

  /** Evaluates one entry against `cutoff`: removes it if expired/unreadable, or returns its metadata. */
  private async sweepEntry(
    meta: string,
    cutoff: number,
  ): Promise<{
    removed: boolean;
    freedBytes: number;
    entry?: { data: string; meta: string; size: number; storedAt: number };
  }> {
    const data = meta.slice(0, -".json".length);
    try {
      const parsed = JSON.parse(await readFile(meta, "utf8")) as Meta;
      const size = Number.isFinite(parsed.size) && parsed.size >= 0 ? parsed.size : 0;
      if (Number.isFinite(parsed.storedAt) && parsed.storedAt > cutoff) {
        return { removed: false, freedBytes: 0, entry: { data, meta, size, storedAt: parsed.storedAt } };
      }
      await rm(data, { force: true });
      await rm(meta, { force: true });
      return { removed: true, freedBytes: size };
    } catch {
      // Unreadable sidecar: drop both halves, the entry is unusable anyway.
      await rm(data, { force: true }).catch(() => {});
      await rm(meta, { force: true }).catch(() => {});
      return { removed: true, freedBytes: 0 };
    }
  }

  private async removeOrphanData(data: string, meta: string): Promise<number | null> {
    try {
      await stat(meta);
      return null; // Sidecar exists now.
    } catch {
      const size = await stat(data)
        .then((info) => info.size)
        .catch(() => 0);
      await rm(data, { force: true }).catch(() => {});
      return size;
    }
  }

  private async evictIfUnchanged(candidate: {
    data: string;
    meta: string;
    size: number;
    storedAt: number;
  }): Promise<number | null> {
    try {
      const current = JSON.parse(await readFile(candidate.meta, "utf8")) as Meta;
      if (current.storedAt !== candidate.storedAt) return null;
      await rm(candidate.data, { force: true });
      await rm(candidate.meta, { force: true });
      return candidate.size;
    } catch {
      return null;
    }
  }

  /** A fresh cached entry for `key`, or `null` when absent or older than the TTL. */
  async get(key: string, maxAgeMs = this.ttlMs): Promise<CacheHit | null> {
    if (this.ttlMs <= 0) return null;
    const entry = await this.read(key);
    if (!entry) return null;
    return Date.now() - entry.storedAt > Math.min(this.ttlMs, maxAgeMs) ? null : entry;
  }

  /**
   * The cached entry for `key` whatever its age (until the sweep removes it), for a caller that would
   * otherwise have nothing to serve at all.
   */
  async getStale(key: string): Promise<CacheHit | null> {
    return this.read(key);
  }

  /** Reads an entry and its metadata without judging its age. */
  private async read(key: string): Promise<CacheHit | null> {
    const { data, meta } = this.paths(key);
    try {
      const parsed = JSON.parse(await readFile(meta, "utf8")) as Meta;
      if (!Number.isFinite(parsed.storedAt)) return null;
      const info = await stat(data);
      if (info.size !== parsed.size) return null;
      return {
        stream: () => createReadStream(data),
        ...(typeof parsed.provider === "string" ? { provider: parsed.provider } : {}),
        contentType: parsed.contentType,
        contentLength: parsed.size,
        storedAt: parsed.storedAt,
      };
    } catch {
      return null;
    }
  }

  /** Stores `source` under `key`, returning the resulting cache hit so the caller can serve it. */
  async put(key: string, source: Readable, contentType: string, provider?: string): Promise<CacheHit> {
    const { data, meta } = this.paths(key);
    await mkdir(this.dir, { recursive: true });
    const temporary = `${data}.${process.pid}.${Date.now()}.${Math.random().toString(36).slice(2)}.tmp`;
    const temporaryMeta = `${temporary}.meta.tmp`;
    this.activeTemps.add(temporary);
    this.activeTemps.add(temporaryMeta);
    let tempOwnedByStream = false;
    try {
      await pipeline(source, createWriteStream(temporary));
      const info = await stat(temporary);
      const storedAt = Date.now();
      if (this.ttlMs <= 0) {
        tempOwnedByStream = true;
        return {
          stream: () => {
            const read = createReadStream(temporary);
            const cleanup = (): void => {
              this.activeTemps.delete(temporary);
              void rm(temporary, { force: true }).catch(() => {});
            };
            read.once("close", cleanup);
            read.once("error", cleanup);
            return read;
          },
          contentType,
          contentLength: info.size,
          storedAt,
        };
      }
      // Write the sidecar *before* publishing the data file, so a reader can never see a fresh data
      // file described by the previous entry's metadata (which `get` would then reject on the size
      // check, making the key permanently un-cacheable).
      const record: Meta = { contentType, storedAt, size: info.size, ...(provider ? { provider } : {}) };
      await this.exclusive(async () => {
        await writeFile(temporaryMeta, JSON.stringify(record));
        await rename(temporary, data);
        await rename(temporaryMeta, meta);
      });
      return {
        stream: () => createReadStream(data),
        contentType,
        contentLength: info.size,
        storedAt: record.storedAt,
        ...(provider ? { provider } : {}),
      };
    } catch (error) {
      await rm(temporary, { force: true }).catch(() => {});
      await rm(temporaryMeta, { force: true }).catch(() => {});
      this.log.warn({ err: error, key }, "File cache write failed.");
      throw error;
    } finally {
      if (!tempOwnedByStream) this.activeTemps.delete(temporary);
      this.activeTemps.delete(temporaryMeta);
    }
  }

  /**
   * Returns the cached entry for `key`, fetching it through `open` on a miss — with only **one**
   * upstream fetch in flight per key.
   *
   * Without this each concurrent request for the same uncached app triggered its own upstream
   * packaging job (minutes of work for a large title) and they all raced to write the same cache
   * entry. Followers here await the leader's result and then serve it from disk.
   */
  async getOrFetch(
    key: string,
    contentType: string,
    open: () => Promise<Readable>,
    options: { maxAgeMs?: number; provider?: () => string } = {},
  ): Promise<{ hit: CacheHit; cached: boolean }> {
    const fetch = async () => {
      const stream = await open();
      return this.put(key, stream, contentType, options.provider?.());
    };
    if (this.ttlMs <= 0) {
      return { hit: await fetch(), cached: false };
    }
    const existing = await this.get(key, options.maxAgeMs);
    if (existing) return { hit: existing, cached: true };

    const pending = this.inFlight.get(key);
    if (pending) return { hit: await pending, cached: true };

    const work = fetch();
    this.inFlight.set(key, work);
    try {
      return { hit: await work, cached: false };
    } finally {
      this.inFlight.delete(key);
    }
  }
}
