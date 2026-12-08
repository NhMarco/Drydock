// Shared positive Steam AppID validation across all proxy routes.

export const APPID_PATTERN = /^[1-9][0-9]{0,9}$/;
export const MAX_APPID = 0x7fff_ffff;

/** Returns whether `raw` is a positive 32-bit signed Steam AppID without leading zeroes. */
export function isValidAppId(raw: string): boolean {
  return parseAppId(raw) !== null;
}

/** Parses `raw` as a positive 32-bit signed Steam AppID, or `null` if invalid. */
export function parseAppId(raw: string): number | null {
  if (!APPID_PATTERN.test(raw)) return null;
  const parsed = Number.parseInt(raw, 10);
  if (!Number.isSafeInteger(parsed) || parsed < 1 || parsed > MAX_APPID) return null;
  return parsed;
}
