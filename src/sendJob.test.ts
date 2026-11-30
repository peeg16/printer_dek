import { describe, expect, it } from 'vitest';
import type { PrintCaps } from './api';
import { route } from './sendJob';

const caps = (p: Partial<PrintCaps>): PrintCaps => ({
	resource: 'ipp/print',
	pdf: true,
	color: false,
	colorModes: [],
	sides: [],
	media: [],
	mediaDefault: null,
	copiesMax: 99,
	rasterDpi: 600,
	qualityHigh: true,
	optimizeText: true,
	...p,
});

describe('route', () => {
	it('uses clear raster whenever the printer takes it', () => {
		expect(route(caps({}), { clear: true, darkness: 3 })).toBe('raster');
	});

	it('sends the PDF when clear print is off', () => {
		expect(route(caps({}), { clear: false, darkness: 3 })).toBe('pdf');
	});

	it('always rasterizes for printers without PDF (HP M126nw)', () => {
		expect(route(caps({ pdf: false }), { clear: false, darkness: 3 })).toBe('raster');
	});

	it('falls back to PDF, or nothing, without raster support', () => {
		expect(route(caps({ rasterDpi: null }), { clear: true, darkness: 3 })).toBe('pdf');
		expect(route(caps({ rasterDpi: null, pdf: false }), { clear: true, darkness: 3 })).toBeNull();
	});
});
