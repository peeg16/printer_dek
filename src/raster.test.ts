import { describe, expect, it } from 'vitest';
import {
	bitsToRgba,
	dither,
	GrayImage,
	inkBox,
	placeCentered,
	placeOnRoll,
	toBits,
} from './raster';

/** Image from rows of "#" (black) and "." (white). */
const img = (...rows: string[]): GrayImage => ({
	width: rows[0].length,
	height: rows.length,
	lum: Uint8Array.from(rows.join('').split(''), (c) => (c === '#' ? 0 : c === '+' ? 150 : 255)),
});

describe('toBits', () => {
	it('packs dark pixels as 1 bits, MSB first, rows padded', () => {
		const bits = toBits(img('#........#', '..........', '+.........'), 200);
		expect(Array.from(bits)).toEqual([0b1000_0000, 0b0100_0000, 0, 0, 0b1000_0000, 0]);
	});

	it('darkness threshold decides whether grey prints', () => {
		expect(toBits(img('+'), 140)[0]).toBe(0);
		expect(toBits(img('+'), 205)[0]).toBe(0x80);
	});
});

describe('inkBox', () => {
	it('finds the printed area of a receipt in the corner of a page', () => {
		expect(inkBox(img('......', '.##...', '..#...', '......'), 200)).toEqual({
			left: 1,
			top: 1,
			width: 2,
			height: 2,
		});
	});

	it('is null for a blank page', () => {
		expect(inkBox(img('...', '...'), 200)).toBeNull();
	});
});

describe('placeCentered', () => {
	it('centres the box on the paper width with blank rows around it', () => {
		const src = img('......', '.##...', '..#...', '......');
		const out = placeCentered(src, inkBox(src, 200)!, 6, 1);
		expect(out.width).toBe(6);
		expect(out.height).toBe(4);
		const rows = Array.from({ length: out.height }, (_, y) =>
			Array.from(out.lum.subarray(y * 6, y * 6 + 6), (v) => (v < 128 ? '#' : '.')).join(''),
		);
		expect(rows).toEqual(['......', '..##..', '...#..', '......']);
	});
});

describe('placeOnRoll', () => {
	const box = { left: 0, top: 0, width: 2, height: 1 };
	const row = (g: GrayImage) => Array.from(g.lum, (v) => (v === 0 ? '#' : '.')).join('');
	it('aligns inside the side margins', () => {
		expect(row(placeOnRoll(img('##'), box, 10, { align: 'left', margin: 1 }))).toBe('.##.......');
		expect(row(placeOnRoll(img('##'), box, 10, { align: 'center', margin: 1 }))).toBe('....##....');
		expect(row(placeOnRoll(img('##'), box, 10, { align: 'right', margin: 1 }))).toBe('.......##.');
	});
});

describe('dither', () => {
	it('turns mid grey into about half black dots, keeps black and white', () => {
		const n = 32;
		const grey = { width: n, height: n, lum: new Uint8Array(n * n).fill(128) };
		const black = Array.from(dither(grey).lum).filter((v) => v === 0).length;
		expect(black / (n * n)).toBeGreaterThan(0.4);
		expect(black / (n * n)).toBeLessThan(0.6);
		expect(Array.from(dither(img('#.')).lum)).toEqual([0, 255]);
	});
});

describe('bitsToRgba', () => {
	it('draws 1 bits dark and 0 bits white', () => {
		const px = bitsToRgba(Uint8Array.from([0b1000_0000]), 2, 1);
		expect(px[0]).toBeLessThan(50);
		expect(px[4]).toBe(255);
	});
});
