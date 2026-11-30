import { describe, expect, it } from 'vitest';
import { deviceKey } from './api';

describe('deviceKey', () => {
	it('ignores case and the trailing dot of mDNS host names', () => {
		expect(deviceKey({ host: 'NPI3F2A1C.local.' })).toBe(deviceKey({ host: 'npi3f2a1c.local' }));
	});

	it('tells printers behind the local CUPS server apart by queue', () => {
		const a = deviceKey({ host: 'localhost', ippResource: 'printers/A' });
		const b = deviceKey({ host: 'localhost', ippResource: 'printers/B' });
		expect(a).not.toBe(b);
	});

	it('matches a found printer with the device saved from it', () => {
		const found = { host: 'localhost', ippResource: 'printers/A' };
		const saved = { host: 'localhost', hints: { ippResource: 'printers/A' } };
		expect(deviceKey(found)).toBe(deviceKey(saved));
	});
});
