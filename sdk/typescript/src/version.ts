/**
 * SDK↔daemon compatibility math (pure, IO-free).
 *
 * Compares the literal SemVer MAJOR of the daemon and the SDK and rejects when
 * they differ by more than the window. Pre-1.0 (both major 0) the window is
 * always satisfied — the mechanism is inert until 1.0 by design (see
 * packaging-readiness invariant 5).
 */

/** Max allowed |daemon.major − sdk.major|. Not env-configurable by design. */
export const COMPAT_WINDOW_MAJORS = 2;

/** Leading-integer major, tolerant of a leading `v` and pre-release/build suffixes. */
export function parseMajor(version: string): number | undefined {
  const m = /^\s*v?(\d+)/.exec(version);
  return m ? Number(m[1]) : undefined;
}

/**
 * True when the daemon is within COMPAT_WINDOW_MAJORS of the SDK. If either
 * version is unparseable we cannot compare, so we return true (don't reject) —
 * the `/v1/about` `api_versions_supported` check remains the protocol guard.
 */
export function isWithinCompatWindow(daemonVersion: string, sdkVersion: string): boolean {
  const d = parseMajor(daemonVersion);
  const s = parseMajor(sdkVersion);
  if (d === undefined || s === undefined) return true;
  return Math.abs(d - s) <= COMPAT_WINDOW_MAJORS;
}
