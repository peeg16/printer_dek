// Pure pixel helpers for printing: no DOM, no PDF.js, so they are easy to test.

/** A page as 8-bit luminance, one byte a pixel, row by row. */
export interface GrayImage {
	width: number;
	height: number;
	/** 0 = black … 255 = white. */
	lum: Uint8Array;
}

/** Pure black/white at `threshold`: 1 bit a pixel, rows padded to bytes, MSB first, 1 = black. */
export function toBits(img: GrayImage, threshold: number): Uint8Array {
	const rowBytes = Math.ceil(img.width / 8);
	const out = new Uint8Array(rowBytes * img.height);
	for (let y = 0; y < img.height; y++) {
		const src = y * img.width;
		const row = y * rowBytes;
		for (let x = 0; x < img.width; x++) {
			if (img.lum[src + x] < threshold) out[row + (x >> 3)] |= 0x80 >> (x & 7);
		}
	}
	return out;
}

/** Bounding box of the pixels darker than `threshold`, or null for a blank page. */
export function inkBox(img: GrayImage, threshold: number) {
	let top = -1;
	let bottom = -1;
	let left = img.width;
	let right = -1;
	for (let y = 0; y < img.height; y++) {
		const row = y * img.width;
		let rowLeft = -1;
		let rowRight = -1;
		for (let x = 0; x < img.width; x++) {
			if (img.lum[row + x] < threshold) {
				if (rowLeft < 0) rowLeft = x;
				rowRight = x;
			}
		}
		if (rowLeft >= 0) {
			if (top < 0) top = y;
			bottom = y;
			left = Math.min(left, rowLeft);
			right = Math.max(right, rowRight);
		}
	}
	return top < 0 ? null : { left, top, width: right - left + 1, height: bottom - top + 1 };
}

export type Align = 'left' | 'center' | 'right';

/**
 * Copy `box` of `img` into a white image `width` wide: aligned within the
 * printable area (`margin` blank pixels each side), with `pad` blank rows
 * above and below.
 */
export function placeOnRoll(
	img: GrayImage,
	box: { left: number; top: number; width: number; height: number },
	width: number,
	opts: { align?: Align; margin?: number; pad?: number } = {},
): GrayImage {
	const margin = Math.max(0, Math.min(opts.margin ?? 0, Math.floor((width - 8) / 2)));
	const pad = opts.pad ?? 0;
	const usable = width - 2 * margin;
	const w = Math.min(box.width, usable);
	const height = box.height + 2 * pad;
	const lum = new Uint8Array(width * height).fill(255);
	const align = opts.align ?? 'center';
	const dx =
		margin + (align === 'left' ? 0 : align === 'right' ? usable - w : Math.floor((usable - w) / 2));
	for (let y = 0; y < box.height; y++) {
		const src = (box.top + y) * img.width + box.left;
		lum.set(img.lum.subarray(src, src + w), (pad + y) * width + dx);
	}
	return { width, height, lum };
}

/** Copy `box` of `img` centred into a white image `width` wide, with `pad` blank rows above and below. */
export function placeCentered(
	img: GrayImage,
	box: { left: number; top: number; width: number; height: number },
	width: number,
	pad: number,
): GrayImage {
	return placeOnRoll(img, box, width, { align: 'center', pad });
}

/**
 * Shades as dot patterns (Floyd–Steinberg), for logos and photos on a
 * printer that only prints black dots. `gamma` > 1 darkens. Returns pure
 * 0/255 pixels; toBits(…, 128) then gives the same picture.
 */
export function dither(img: GrayImage, gamma = 1): GrayImage {
	const { width: W, height: H } = img;
	const err = new Float32Array(W * H);
	for (let i = 0; i < err.length; i++) err[i] = 255 * Math.pow(img.lum[i] / 255, gamma);
	const out = new Uint8Array(W * H);
	for (let y = 0; y < H; y++) {
		for (let x = 0; x < W; x++) {
			const i = y * W + x;
			const old = err[i];
			const v = old < 128 ? 0 : 255;
			out[i] = v;
			const e = old - v;
			if (x + 1 < W) err[i + 1] += (e * 7) / 16;
			if (y + 1 < H) {
				if (x > 0) err[i + W - 1] += (e * 3) / 16;
				err[i + W] += (e * 5) / 16;
				if (x + 1 < W) err[i + W + 1] += e / 16;
			}
		}
	}
	return { width: W, height: H, lum: out };
}

/** 1-bit rows (MSB first, 1 = black) as RGBA pixels, for showing a preview on a canvas. */
export function bitsToRgba(
	bits: Uint8Array,
	width: number,
	height: number,
): Uint8ClampedArray<ArrayBuffer> {
	const rowBytes = Math.ceil(width / 8);
	const out = new Uint8ClampedArray(width * height * 4);
	for (let y = 0; y < height; y++) {
		for (let x = 0; x < width; x++) {
			const black = bits[y * rowBytes + (x >> 3)] & (0x80 >> (x & 7));
			const o = (y * width + x) * 4;
			const v = black ? 20 : 255;
			out[o] = out[o + 1] = out[o + 2] = v;
			out[o + 3] = 255;
		}
	}
	return out;
}
