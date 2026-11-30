import { deviceKey, Discovered, Reach } from './api';

/** Reach results by device key; missing = not checked yet. */
export type ReachMap = Record<string, Reach>;

/** Printers reached through this computer (USB / installed queues). */
export const isLocal = (d: Discovered) => d.host === 'localhost';

export type ReachState = 'local' | 'online' | 'offline' | 'checking';

export function reachState(d: Discovered, reach: ReachMap): ReachState {
	if (isLocal(d)) return 'local';
	const r = reach[deviceKey(d)];
	return r ? (r.online ? 'online' : 'offline') : 'checking';
}

/** "2 ms", "<1 ms", "1.2 s". */
export function formatMs(ms: number): string {
	if (ms < 1) return '<1 ms';
	if (ms < 1000) return `${Math.round(ms)} ms`;
	return `${(ms / 1000).toFixed(1)} s`;
}

/**
 * Closest first: answering network printers by response time, then
 * printers on this computer, then ones still being checked, then ones not
 * answering. Same rank: by name.
 */
export function sortByReach(list: Discovered[], reach: ReachMap): Discovered[] {
	const rank = (d: Discovered): [number, number] => {
		const s = reachState(d, reach);
		if (s === 'online') return [0, reach[deviceKey(d)].ms ?? 0];
		if (s === 'local') return [1, 0];
		if (s === 'checking') return [2, 0];
		return [3, 0];
	};
	return [...list].sort((a, b) => {
		const [ra, ma] = rank(a);
		const [rb, mb] = rank(b);
		return ra - rb || ma - mb || a.name.localeCompare(b.name);
	});
}
