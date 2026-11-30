import { describe, expect, it } from 'vitest';
import { Discovered } from './api';
import { formatMs, reachState, sortByReach } from './reach';

const dev = (host: string, name: string, extra: Partial<Discovered> = {}): Discovered => ({
	host,
	name,
	addresses: [],
	scanner: false,
	printer: true,
	esclRoot: null,
	ippResource: null,
	...extra,
});

describe('sortByReach', () => {
	it('puts answering printers first, fastest first, then local, unchecked, offline', () => {
		const far = dev('10.0.0.9', 'Far');
		const near = dev('10.0.0.2', 'Near');
		const off = dev('10.0.0.3', 'Off');
		const usb = dev('localhost', 'USB', { ippResource: 'printers/usb' });
		const unknown = dev('10.0.0.4', 'Unknown');
		const reach = {
			'10.0.0.9': { host: '10.0.0.9', online: true, ms: 40 },
			'10.0.0.2': { host: '10.0.0.2', online: true, ms: 2 },
			'10.0.0.3': { host: '10.0.0.3', online: false, ms: null },
		};
		expect(sortByReach([off, unknown, usb, far, near], reach).map((d) => d.name)).toEqual([
			'Near',
			'Far',
			'USB',
			'Unknown',
			'Off',
		]);
		expect(reachState(usb, reach)).toBe('local');
		expect(reachState(unknown, reach)).toBe('checking');
	});
});

describe('formatMs', () => {
	it('is short and readable', () => {
		expect(formatMs(0.4)).toBe('<1 ms');
		expect(formatMs(2.3)).toBe('2 ms');
		expect(formatMs(1250)).toBe('1.3 s');
	});
});
