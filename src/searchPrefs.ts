// What a printer search covers beyond this computer's own network: extra
// address ranges (other subnets) and printers added by hand, which stay in
// the list ("Manual") and are checked on every search.
import type { Discovered } from './api';
import { storageGet, storageSet } from './storage';

const RANGES_KEY = 'searchRanges';
const MANUAL_KEY = 'manualPrinters';

function read<T>(key: string, fallback: T): T {
	try {
		return JSON.parse(storageGet(key) ?? '') as T;
	} catch {
		return fallback;
	}
}

export const loadRanges = (): string[] => read<string[]>(RANGES_KEY, []);
export const saveRanges = (r: string[]) => storageSet(RANGES_KEY, JSON.stringify(r));

export const loadManual = (): Discovered[] => read<Discovered[]>(MANUAL_KEY, []);
const saveManual = (list: Discovered[]) => storageSet(MANUAL_KEY, JSON.stringify(list));

const IPV4 = /^(25[0-5]|2[0-4]\d|1?\d?\d)(\.(25[0-5]|2[0-4]\d|1?\d?\d)){3}$/;
export const isIpv4 = (s: string) => IPV4.test(s.trim());

/** Private (10/8, 172.16/12, 192.168/16) or link-local (169.254/16). */
function isPrivate(ip: string) {
	const [a, b] = ip.split('.').map(Number);
	return (
		a === 10 ||
		(a === 172 && b >= 16 && b <= 31) ||
		(a === 192 && b === 168) ||
		(a === 169 && b === 254)
	);
}

/**
 * Why a range line is not accepted, or null when it is. Same rules as the
 * scanner: one address, `a.b.c.d/22`…`/32`, `a.b.c.d-e.f.g.h` or `a.b.c.d-N`,
 * private networks only, at most 1024 addresses.
 */
export function rangeProblem(line: string): 'format' | 'size' | 'public' | null {
	const t = line.trim();
	const cidr = t.match(/^(\S+)\/(\d+)$/);
	const dash = t.match(/^(\S+?)\s*-\s*(\S+)$/);
	let first: string;
	let count: number;
	if (cidr) {
		if (!isIpv4(cidr[1])) return 'format';
		const prefix = Number(cidr[2]);
		if (prefix > 32) return 'format';
		if (prefix < 22) return 'size';
		first = cidr[1];
		count = 2 ** (32 - prefix);
	} else if (dash) {
		if (!isIpv4(dash[1])) return 'format';
		const end = dash[2].includes('.')
			? dash[2]
			: dash[1].split('.').slice(0, 3).concat(dash[2]).join('.');
		if (!isIpv4(end)) return 'format';
		const n = (ip: string) => ip.split('.').reduce((v, o) => v * 256 + Number(o), 0);
		count = n(end) - n(dash[1]) + 1;
		if (count < 1) return 'format';
		if (count > 1024) return 'size';
		if (!isPrivate(end)) return 'public';
		first = dash[1];
	} else {
		if (!isIpv4(t)) return 'format';
		first = t;
		count = 1;
	}
	if (!isPrivate(first)) return 'public';
	return count > 1024 ? 'size' : null;
}

/** Ranges from a text box: one a line (commas also separate), blanks dropped. */
export const parseRangeText = (text: string) =>
	text
		.split(/[\n,]/)
		.map((l) => l.trim())
		.filter(Boolean);

/** Remember a printer typed in by hand; returns the new list. */
export function rememberManual(host: string, name?: string): Discovered[] {
	const h = host.trim();
	const list = loadManual().filter((d) => d.host.toLowerCase() !== h.toLowerCase());
	list.push({
		host: h,
		name: name ?? h,
		addresses: isIpv4(h) ? [h] : [],
		scanner: false,
		printer: true,
		esclRoot: null,
		ippResource: null,
		sources: ['manual'],
	});
	saveManual(list);
	return list;
}

export function forgetManual(host: string): Discovered[] {
	const list = loadManual().filter((d) => d.host.toLowerCase() !== host.toLowerCase());
	saveManual(list);
	return list;
}

/** What to hand the scanner: the ranges plus the hand-added addresses. */
export const scanExtras = () => [
	...loadRanges(),
	...loadManual()
		.map((d) => d.host)
		.filter(isIpv4),
];
