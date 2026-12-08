// Small in-memory TTL cache with single-flight coalescing and stale-on-error backoff so an
// upstream outage neither triggers concurrent stampedes nor hammers upstream on every request.

interface Entry<T> {
  value: T;
  expiresAt: number;
}

export class TtlCache<T> {
  private cached: Entry<T> | null = null;
  private inflight: Promise<Entry<T>> | null = null;

  constructor(
    private readonly loader: () => Promise<{ value: T; ttlMs: number }>,
    private readonly onStaleError: (error: unknown) => void,
    private readonly staleBackoffMs = 30_000,
  ) {}

  async get(): Promise<T> {
    const now = Date.now();
    if (this.cached && this.cached.expiresAt > now) {
      return this.cached.value;
    }
    if (this.inflight) {
      return (await this.inflight).value;
    }

    this.inflight = this.loader()
      .then(({ value, ttlMs }) => {
        const entry = { value, expiresAt: Date.now() + ttlMs };
        this.cached = entry;
        return entry;
      })
      .catch((error) => {
        if (this.cached) {
          this.onStaleError(error);
          this.cached = {
            value: this.cached.value,
            expiresAt: Date.now() + this.staleBackoffMs,
          };
          return this.cached;
        }
        throw error;
      })
      .finally(() => {
        this.inflight = null;
      });

    return (await this.inflight).value;
  }
}
