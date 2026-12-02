// The device list kept between searches. Earlier finds stay listed (slow
// devices don't answer every search), so a fresh find must replace any older
// entry for the same device: one first seen as a bare IP by the port scan,
// or as the queue installed on this computer.
import { deviceKey, Discovered } from './api';

const isLocal = (d: Discovered) => d.host === 'localhost';
const looseName = (n: string) => n.toLowerCase().replace(/[^\p{L}\p{N}]/gu, '');

/** Same rule as the backend: same key, a shared address, or a CUPS queue and the network printer behind it. */
export function sameDevice(a: Discovered, b: Discovered): boolean {
	if (deviceKey(a) === deviceKey(b)) return true;
	const la = isLocal(a);
	const lb = isLocal(b);
	if (!la && !lb) {
		return (
			a.addresses.includes(b.host) ||
			b.addresses.includes(a.host) ||
			a.addresses.some((x) => b.addresses.includes(x))
		);
	}
	if (la && lb) return false;
	return !!a.name && looseName(a.name) === looseName(b.name);
}

const isIp = (h: string) => /^\d+\.\d+\.\d+\.\d+$/.test(h);
/** How good an entry is to keep: a network route over this computer's queue, a host name over a bare IP. */
const rank = (d: Discovered) => (isLocal(d) ? 0 : 2) + (isIp(d.host) ? 0 : 1);

/** Two entries for one device as one: the better-ranked keeps its route and name (`a` on a tie). */
function combine(a: Discovered, b: Discovered): Discovered {
	return rank(b) > rank(a) ? fold(b, a) : fold(a, b);
}

/** Fold `old` into the fresh find `d`: keep d's route and name, add what only `old` knew. */
function fold(d: Discovered, old: Discovered): Discovered {
	return {
		...d,
		addresses: [...new Set([...d.addresses, ...old.addresses])],
		sources: [...new Set([...(d.sources ?? []), ...(old.sources ?? [])])],
		scanner: d.scanner || old.scanner,
		printer: d.printer || old.printer,
		esclRoot: d.esclRoot ?? old.esclRoot,
		seenAt: Math.max(d.seenAt ?? 0, old.seenAt ?? 0) || undefined,
	};
}

/**
 * Merge a search's results into the kept list. Fresh finds win; older
 * entries for the same device are folded into them. Sorted by name.
 */
/**
 * `seen`: when `fresh` was found (a search: now). `null` when tidying the
 * saved list: each entry keeps its own time (entries saved before times were
 * kept count from now, so they get the full grace period).
 */
export function mergeFound(prev: Discovered[], fresh: Discovered[], seen: number | null = Date.now()): Discovered[] {
	let kept = [...prev];
	// Also tidy entries the fresh list repeats among itself.
	const incoming: Discovered[] = [];
	for (const raw of fresh) {
		let d: Discovered = { ...raw, seenAt: seen ?? raw.seenAt ?? Date.now() };
		const dup = incoming.findIndex((x) => sameDevice(x, d));
		if (dup >= 0) {
			d = combine(d, incoming[dup]);
			incoming.splice(dup, 1);
		}
		incoming.push(d);
	}
	for (let d of incoming) {
		for (const old of kept.filter((o) => sameDevice(o, d))) d = combine(d, old);
		kept = kept.filter((o) => !sameDevice(o, d));
		kept.push(d);
	}
	return kept.sort((a, b) => a.name.localeCompare(b.name));
}

/** Devices no search has found for this long are dropped from the list. */
export const STALE_AFTER_MS = 3 * 24 * 3600 * 1000;

/**
 * The list without devices that are gone: not found by any search for
 * STALE_AFTER_MS (a printer shared from a laptop that left, a replaced
 * printer). Devices typed in by hand always stay.
 */
export function dropStale(list: Discovered[], now = Date.now(), maxAge = STALE_AFTER_MS): Discovered[] {
	return list.filter((d) => d.sources?.includes('manual') || (d.seenAt ?? 0) >= now - maxAge);
}
