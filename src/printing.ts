// Client-side document handling for printing and importing:
// - load PDFs and images the user picks,
// - lay their pages out on sheets (page range, pages per sheet, rotation,
//   orientation, scaling) into one PDF the printer takes as-is,
// - rasterize pages (to import them into a scanned document, or as a
//   fallback for PDFs pdf-lib can't open).
import { degrees, PDFDocument, PDFEmbeddedPage, PDFImage, rgb } from 'pdf-lib';
import * as pdfjs from 'pdfjs-dist';
import type { PDFPageProxy } from 'pdfjs-dist';
import { Align, dither, GrayImage, inkBox, placeOnRoll, toBits } from './raster';
import workerUrl from 'pdfjs-dist/build/pdf.worker.min.mjs?url';

pdfjs.GlobalWorkerOptions.workerSrc = workerUrl;

const PT_PER_MM = 72 / 25.4;

// ------------------------------------------------------------------ sources

export interface SourceDoc {
	id: string;
	name: string;
	kind: 'pdf' | 'image';
	/** PDF bytes, or JPEG/PNG bytes for an image. */
	bytes: Uint8Array;
	mime: 'application/pdf' | 'image/jpeg' | 'image/png';
	pages: number;
}

let nextId = 1;
const newId = () => `doc${nextId++}`;

export { ACCEPT } from './files';

export class UnsupportedFile extends Error {
	constructor(public fileName: string) {
		super(`unsupported file: ${fileName}`);
	}
}

function isPdf(b: Uint8Array) {
	return b[0] === 0x25 && b[1] === 0x50 && b[2] === 0x44 && b[3] === 0x46; // %PDF
}
function isJpeg(b: Uint8Array) {
	return b[0] === 0xff && b[1] === 0xd8;
}
function isPng(b: Uint8Array) {
	return b[0] === 0x89 && b[1] === 0x50 && b[2] === 0x4e && b[3] === 0x47;
}

async function loadImage(blob: Blob): Promise<HTMLImageElement> {
	const url = URL.createObjectURL(blob);
	try {
		const img = new Image();
		img.src = url;
		await img.decode();
		return img;
	} finally {
		// decode() has the pixels; the URL isn't needed any more
		setTimeout(() => URL.revokeObjectURL(url), 0);
	}
}

function canvasToBytes(canvas: HTMLCanvasElement, type: 'image/jpeg' | 'image/png', quality = 0.9) {
	return new Promise<Uint8Array>((resolve, reject) =>
		canvas.toBlob(
			(b) =>
				b
					? b.arrayBuffer().then((a) => resolve(new Uint8Array(a)), reject)
					: reject(new Error('encode failed')),
			type,
			quality,
		),
	);
}

/** Any image the webview can decode, re-encoded as PNG. */
async function toPng(blob: Blob): Promise<Uint8Array> {
	const img = await loadImage(blob);
	const c = document.createElement('canvas');
	c.width = img.naturalWidth;
	c.height = img.naturalHeight;
	c.getContext('2d')!.drawImage(img, 0, 0);
	return canvasToBytes(c, 'image/png');
}

export async function pdfPageCount(bytes: Uint8Array): Promise<number> {
	try {
		const d = await PDFDocument.load(bytes, { ignoreEncryption: true, updateMetadata: false });
		return d.getPageCount();
	} catch {
		const task = pdfjs.getDocument({ data: bytes.slice() });
		const n = (await task.promise).numPages;
		await task.destroy();
		return n;
	}
}

export async function loadFile(file: File): Promise<SourceDoc> {
	const bytes = new Uint8Array(await file.arrayBuffer());
	return fromBytes(file.name, bytes, file);
}

export async function fromBytes(name: string, bytes: Uint8Array, blob?: Blob): Promise<SourceDoc> {
	if (isPdf(bytes)) {
		return {
			id: newId(),
			name,
			kind: 'pdf',
			bytes,
			mime: 'application/pdf',
			pages: await pdfPageCount(bytes),
		};
	}
	if (isJpeg(bytes))
		return { id: newId(), name, kind: 'image', bytes, mime: 'image/jpeg', pages: 1 };
	if (isPng(bytes)) return { id: newId(), name, kind: 'image', bytes, mime: 'image/png', pages: 1 };
	try {
		const png = await toPng(blob ?? new Blob([bytes.slice()]));
		return { id: newId(), name, kind: 'image', bytes: png, mime: 'image/png', pages: 1 };
	} catch {
		throw new UnsupportedFile(name);
	}
}

// ------------------------------------------------------------------ ranges

/**
 * "1-3, 5, 8-" -> [1,2,3,5,8,...,total] (1-based, in the order written).
 * Empty means all pages. Returns null when the text can't be parsed or
 * selects nothing.
 */
export function parseRange(text: string, total: number): number[] | null {
	const t = text.trim();
	if (!t) return Array.from({ length: total }, (_, i) => i + 1);
	const out: number[] = [];
	for (const part of t.split(/[,;]+/)) {
		const p = part.trim();
		if (!p) continue;
		const m = /^(\d*)\s*[-–]\s*(\d*)$/.exec(p);
		if (m) {
			const a = m[1] ? +m[1] : 1;
			const b = m[2] ? +m[2] : total;
			if (a < 1 || b < 1) return null;
			const step = a <= b ? 1 : -1;
			for (let i = a; step > 0 ? i <= b : i >= b; i += step) if (i <= total) out.push(i);
		} else if (/^\d+$/.test(p)) {
			const n = +p;
			if (n < 1) return null;
			if (n <= total) out.push(n);
		} else {
			return null;
		}
	}
	return out.length ? out : null;
}

// ------------------------------------------------------------------ paper

export interface Paper {
	/** IPP media name, sent to the printer. */
	media: string;
	label: string;
	/** Portrait size in points. */
	w: number;
	h: number;
}

const FRIENDLY: Record<string, string> = {
	iso_a3: 'A3',
	iso_a4: 'A4',
	iso_a5: 'A5',
	iso_a6: 'A6',
	iso_b5: 'B5',
	jis_b5: 'B5 (JIS)',
	na_letter: 'Letter',
	na_legal: 'Legal',
	na_executive: 'Executive',
	na_foolscap: 'Foolscap',
};

/** Paper sizes from IPP media names, common ones first. */
export function papersFrom(media: string[]): Paper[] {
	const out: Paper[] = [];
	for (const m of media) {
		if (m.startsWith('custom_')) continue;
		const dims = /_(\d+(?:\.\d+)?)x(\d+(?:\.\d+)?)(mm|in)$/.exec(m);
		if (!dims) continue;
		const unit = dims[3] === 'mm' ? PT_PER_MM : 72;
		const w = +dims[1] * unit;
		const h = +dims[2] * unit;
		const key = m.slice(0, m.indexOf('_', m.indexOf('_') + 1));
		const friendly = FRIENDLY[key];
		if (!friendly) continue; // envelopes, photo and index cards: not for documents
		out.push({ media: m, label: friendly, w: Math.min(w, h), h: Math.max(w, h) });
	}
	const order = Object.values(FRIENDLY);
	return out.sort((a, b) => order.indexOf(a.label) - order.indexOf(b.label));
}

export const A4: Paper = {
	media: 'iso_a4_210x297mm',
	label: 'A4',
	w: 210 * PT_PER_MM,
	h: 297 * PT_PER_MM,
};

// ------------------------------------------------------------------ layout

export type PerSheet = 1 | 2 | 4 | 6 | 9 | 16;
export type Orientation = 'auto' | 'portrait' | 'landscape';
export type Rotation = 0 | 90 | 180 | 270;

export interface Layout {
	/** Page selection over all documents together, e.g. "1-3, 5". */
	range: string;
	/** Print each selected page this many times in a row (e.g. 4 tickets on a sheet). */
	repeat?: number;
	perSheet: PerSheet;
	orientation: Orientation;
	/** Extra clockwise rotation for every page. */
	rotate: Rotation;
	/** Scale pages to the sheet (else 100%, centered). */
	fit: boolean;
	/**
	 * Finer scaling (one page a sheet): "fit" = `fit: true`, "actual" = 100%,
	 * "shrink" = 100% unless the page is too big for the sheet. Overrides `fit`.
	 */
	scale?: ScaleMode;
	/** Where a page sits in its cell: centred (default) or against the top. */
	align?: 'center' | 'top';
	/** Each selected page on a sheet of its own size, unscaled (receipts). Ignores the paper. */
	keepPageSize?: boolean;
	borders: boolean;
	paper: Paper;
}

export type ScaleMode = 'fit' | 'shrink' | 'actual';

const GRID: Record<PerSheet, [number, number]> = {
	// [columns, rows] on a portrait sheet
	1: [1, 1],
	2: [1, 2],
	4: [2, 2],
	6: [2, 3],
	9: [3, 3],
	16: [4, 4],
};

/** Hardware margins are ~4.2 mm on most lasers; stay clear of them. */
const MARGIN = 6 * PT_PER_MM;
const GAP = 4 * PT_PER_MM;

interface Item {
	draw: PDFEmbeddedPage | PDFImage;
	/** Natural size in points, before any rotation. */
	w: number;
	h: number;
	/** Clockwise rotation already in the source (/Rotate). */
	rot: number;
}

/** Where an item lands, in the sheet's own (possibly landscape) frame. */
export interface Placement {
	cx: number;
	cy: number;
	cellW: number;
	cellH: number;
}

/** Sheet frame and cells for a layout. Landscape frames are turned onto portrait paper when drawn. */
export function sheetFrame(layout: Layout, firstLandscape: boolean) {
	const [c, r] = GRID[layout.perSheet];
	// Two and six per sheet read naturally on a landscape sheet.
	const naturalLandscape = layout.perSheet === 2 || layout.perSheet === 6;
	const landscape =
		layout.orientation === 'landscape' ||
		(layout.orientation === 'auto' && (layout.perSheet === 1 ? firstLandscape : naturalLandscape));
	// The grid turns with the sheet: two-up is stacked on portrait, side by side on landscape.
	const [cols2, rows2] = landscape ? [r, c] : [c, r];
	const W = landscape ? layout.paper.h : layout.paper.w;
	const H = landscape ? layout.paper.w : layout.paper.h;
	const cellW = (W - 2 * MARGIN - (cols2 - 1) * GAP) / cols2;
	const cellH = (H - 2 * MARGIN - (rows2 - 1) * GAP) / rows2;
	const cells: Placement[] = [];
	for (let y = 0; y < rows2; y++)
		for (let x = 0; x < cols2; x++)
			cells.push({
				cx: MARGIN + x * (cellW + GAP) + cellW / 2,
				// PDF y grows upwards: first row at the top
				cy: H - MARGIN - y * (cellH + GAP) - cellH / 2,
				cellW,
				cellH,
			});
	return { landscape, W, H, cells };
}

async function collectItems(out: PDFDocument, docs: SourceDoc[]): Promise<Item[]> {
	const items: Item[] = [];
	for (const d of docs) {
		if (d.kind === 'image') {
			const img =
				d.mime === 'image/png' ? await out.embedPng(d.bytes) : await out.embedJpg(d.bytes);
			// Images have no physical size; assume 150 dpi for "actual size".
			items.push({ draw: img, w: (img.width * 72) / 150, h: (img.height * 72) / 150, rot: 0 });
			continue;
		}
		let src: PDFDocument | null = null;
		try {
			src = await PDFDocument.load(d.bytes, { ignoreEncryption: false, updateMetadata: false });
		} catch {
			src = null;
		}
		if (src) {
			const pages = src.getPages();
			// Only the visible area (CropBox) — the rest of the MediaBox would
			// show as an empty strip next to the page.
			const boxes = pages.map((pg) => {
				const m = pg.getMediaBox();
				const c = pg.getCropBox();
				const left = Math.max(m.x, c.x);
				const bottom = Math.max(m.y, c.y);
				const right = Math.min(m.x + m.width, c.x + c.width);
				const top = Math.min(m.y + m.height, c.y + c.height);
				return right > left && top > bottom ? { left, bottom, right, top } : undefined;
			});
			const embedded = await out.embedPages(pages, boxes);
			embedded.forEach((e, i) => {
				items.push({
					draw: e,
					w: e.width,
					h: e.height,
					rot: ((pages[i].getRotation().angle % 360) + 360) % 360,
				});
			});
		} else {
			// Encrypted or unusual PDFs: print a rendering of each page.
			for (const jpg of await rasterize(d.bytes, 200)) {
				const img = await out.embedJpg(jpg.bytes);
				items.push({ draw: img, w: (img.width * 72) / 200, h: (img.height * 72) / 200, rot: 0 });
			}
		}
	}
	return items;
}

/** Total pages over all documents. */
export const totalPages = (docs: SourceDoc[]) => docs.reduce((n, d) => n + d.pages, 0);

export interface Composed {
	pdf: Uint8Array;
	sheets: number;
	/** Printed pages selected by the range. */
	pages: number;
}

/**
 * Lay the selected pages out on sheets. Every output page is portrait paper
 * (landscape layouts are turned on it) so printers never need to auto-rotate.
 */
export async function compose(docs: SourceDoc[], layout: Layout): Promise<Composed> {
	const out = await PDFDocument.create();
	out.setProducer('DragonPrinter');
	out.setCreator('DragonPrinter');
	const all = await collectItems(out, docs);
	const picked = parseRange(layout.range, all.length) ?? [];
	const repeat = Math.max(1, Math.floor(layout.repeat ?? 1));
	const items = picked.flatMap((n) => Array<Item>(repeat).fill(all[n - 1]));
	const userCw = layout.rotate;

	// Effective clockwise rotation of an item, before auto-fitting.
	const baseCw = (it: Item) => (it.rot + userCw) % 360;
	const isLandscape = (it: Item) => {
		const cw = baseCw(it);
		const [w, h] = cw % 180 ? [it.h, it.w] : [it.w, it.h];
		return w > h;
	};

	if (layout.keepPageSize) {
		for (const it of items) {
			const page = out.addPage([it.w, it.h]);
			if (it.draw instanceof PDFImage)
				page.drawImage(it.draw, { x: 0, y: 0, width: it.w, height: it.h });
			else page.drawPage(it.draw, { x: 0, y: 0 });
			if (it.rot) page.setRotation(degrees(it.rot));
		}
		const pdf = await out.save();
		return { pdf, sheets: out.getPageCount(), pages: items.length };
	}

	const frame = sheetFrame(layout, items.length > 0 && isLandscape(items[0]));
	const per = frame.cells.length;
	const { w: PW, h: PH } = layout.paper;

	for (let s = 0; s < items.length; s += per) {
		const page = out.addPage([PW, PH]);
		// One-up auto: each sheet follows its own page's orientation.
		const f =
			layout.perSheet === 1 && layout.orientation === 'auto'
				? sheetFrame(layout, isLandscape(items[s]))
				: frame;
		items.slice(s, s + per).forEach((it, i) => {
			const cell = f.cells[i];
			let cw = baseCw(it);
			let [w, h] = cw % 180 ? [it.h, it.w] : [it.w, it.h];
			// Auto: turn pages that fit their cell better the other way.
			if (
				layout.orientation === 'auto' &&
				layout.perSheet > 1 &&
				w > h !== cell.cellW > cell.cellH
			) {
				// Turn whichever way brings it upright, else the usual landscape turn (top to the left).
				cw = (cw + 90) % 360 === 0 ? 0 : (cw + 270) % 360;
				[w, h] = [h, w];
			}
			const fit = Math.min(cell.cellW / w, cell.cellH / h);
			const mode: ScaleMode = layout.scale ?? (layout.fit ? 'fit' : 'actual');
			const scale =
				layout.perSheet > 1 || mode === 'fit' ? fit : mode === 'shrink' ? Math.min(1, fit) : 1;
			const sw = it.w * scale;
			const sh = it.h * scale;
			// pdf-lib rotates counter-clockwise about the anchor (lower-left corner).
			let ccw = (360 - cw) % 360;
			const bw = ccw % 180 ? sh : sw;
			const bh = ccw % 180 ? sw : sh;
			const minX = ccw === 90 ? -sh : ccw === 180 ? -sw : 0;
			const minY = ccw === 180 ? -sh : ccw === 270 ? -sw : 0;
			// Top alignment: the box's top edge on the cell's top edge (PDF y grows upwards).
			const cy = layout.align === 'top' ? cell.cy + cell.cellH / 2 - bh / 2 : cell.cy;
			let x = cell.cx - bw / 2 - minX;
			let y = cy - bh / 2 - minY;
			let bx = cell.cx - bw / 2;
			let by = cy - bh / 2;
			let bW = bw;
			let bH = bh;
			if (f.landscape) {
				// Landscape frame onto portrait paper: turn 90° counter-clockwise.
				[x, y] = [PW - y, x];
				[bx, by, bW, bH] = [PW - by - bh, bx, bh, bw];
				ccw = (ccw + 90) % 360;
			}
			const opts = { x, y, xScale: scale, yScale: scale, rotate: degrees(ccw) };
			if (it.draw instanceof PDFImage) {
				page.drawImage(it.draw, { x, y, width: sw, height: sh, rotate: degrees(ccw) });
			} else {
				page.drawPage(it.draw, opts);
			}
			if (layout.borders && layout.perSheet > 1) {
				page.drawRectangle({
					x: bx,
					y: by,
					width: bW,
					height: bH,
					borderColor: rgb(0.6, 0.6, 0.6),
					borderWidth: 0.5,
				});
			}
		});
	}
	const pdf = await out.save();
	return { pdf, sheets: out.getPageCount(), pages: items.length };
}

/**
 * Split printed sides for manual two-sided printing: fronts are sides
 * 1,3,5…; backs are 2,4,6… (a blank side pads an odd count). Backs are
 * reversed by default because the printed stack comes out last sheet on top.
 */
export async function splitForManualDuplex(pdf: Uint8Array, copies: number, reverseBacks: boolean) {
	const src = await PDFDocument.load(pdf);
	const n = src.getPageCount();
	const sides: (number | null)[] = [];
	for (let c = 0; c < copies; c++) {
		for (let i = 0; i < n; i++) sides.push(i);
		if (n % 2) sides.push(null); // each copy starts on a new sheet
	}
	const fronts = sides.filter((_, i) => i % 2 === 0);
	let backs = sides.filter((_, i) => i % 2 === 1);
	if (reverseBacks) backs = backs.reverse();
	const [w, h] = (() => {
		const p = src.getPage(0).getSize();
		return [p.width, p.height];
	})();
	const build = async (list: (number | null)[]) => {
		const d = await PDFDocument.create();
		for (const i of list) {
			if (i === null) d.addPage([w, h]);
			else d.addPage((await d.copyPages(src, [i]))[0]);
		}
		return d.save();
	};
	return { fronts: await build(fronts), backs: await build(backs), sheets: fronts.length };
}

// ------------------------------------------------------------------ rendering

/** Render PDF pages to JPEG. `pages` are 1-based; all when omitted. */
export async function rasterize(
	bytes: Uint8Array,
	dpi: number,
	pages?: number[],
	quality = 0.88,
): Promise<{ bytes: Uint8Array; width: number; height: number }[]> {
	const task = pdfjs.getDocument({ data: bytes.slice() });
	const doc = await task.promise;
	try {
		const list = pages ?? Array.from({ length: doc.numPages }, (_, i) => i + 1);
		const out = [];
		for (const n of list) {
			const page = await doc.getPage(n);
			const vp = page.getViewport({ scale: dpi / 72 });
			const c = document.createElement('canvas');
			c.width = Math.round(vp.width);
			c.height = Math.round(vp.height);
			const ctx = c.getContext('2d')!;
			ctx.fillStyle = '#fff';
			ctx.fillRect(0, 0, c.width, c.height);
			await page.render({ canvas: c, canvasContext: ctx, viewport: vp }).promise;
			out.push({
				bytes: await canvasToBytes(c, 'image/jpeg', quality),
				width: c.width,
				height: c.height,
			});
			page.cleanup();
		}
		return out;
	} finally {
		await task.destroy();
	}
}

/** Small previews of the first `max` pages, as object URLs (caller revokes). */
export async function thumbnails(bytes: Uint8Array, width: number, max: number): Promise<string[]> {
	const task = pdfjs.getDocument({ data: bytes.slice() });
	const doc = await task.promise;
	try {
		const urls: string[] = [];
		for (let n = 1; n <= Math.min(max, doc.numPages); n++) {
			const page = await doc.getPage(n);
			const base = page.getViewport({ scale: 1 });
			const vp = page.getViewport({ scale: (width * window.devicePixelRatio) / base.width });
			const c = document.createElement('canvas');
			c.width = Math.round(vp.width);
			c.height = Math.round(vp.height);
			const ctx = c.getContext('2d')!;
			ctx.fillStyle = '#fff';
			ctx.fillRect(0, 0, c.width, c.height);
			await page.render({ canvas: c, canvasContext: ctx, viewport: vp }).promise;
			const b = await canvasToBytes(c, 'image/jpeg', 0.8);
			urls.push(URL.createObjectURL(new Blob([b.slice()], { type: 'image/jpeg' })));
			page.cleanup();
		}
		return urls;
	} finally {
		await task.destroy();
	}
}

/**
 * Pages of a file as JPEG/PNG images for a scanned document: PDFs are
 * rendered at `dpi`, JPEG/PNG pass through, other images become PNG.
 */
export async function filePagesAsImages(file: File, dpi: number): Promise<Uint8Array[]> {
	const doc = await loadFile(file);
	if (doc.kind === 'image') return [doc.bytes];
	return (await rasterize(doc.bytes, dpi)).map((p) => p.bytes);
}

// ------------------------------------------------------------------ clear raster

/**
 * Darkness 1–5: how light a grey still prints as solid black in clear mode.
 * Web pages and billing systems use grey text (#333–#999) and anti-aliased
 * edges; a mono laser dithers those into faint dots. Clear mode turns every
 * pixel darker than the threshold black and the rest white. 3 suits most
 * bills: grey text turns black, light row shading (#ccc and lighter) stays white.
 */
export type Darkness = 1 | 2 | 3 | 4 | 5;
export const DARKNESS_THRESHOLD: Record<Darkness, number> = {
	1: 140,
	2: 175,
	3: 205,
	4: 225,
	5: 240,
};

export interface RasterJob {
	/** [width, height] in pixels, per page. */
	sizes: [number, number][];
	/** Every page's pixels back to back (see `depth`). */
	data: Uint8Array;
	/** "bits": 1 bit a pixel, rows padded to bytes, MSB first, 1 = black. "gray": 8-bit, 0 = black. */
	depth: 'bits' | 'gray';
	dpi: number;
}

/** Canvas pixels rendered at once: WebKit refuses canvases over ~16.7 M pixels. */
const BAND_PIXELS = 6_000_000;

/** Luminance (0 black … 255 white) of the RGBA pixel at `i`. */
const lum = (d: Uint8ClampedArray, i: number) =>
	(d[i] * 299 + d[i + 1] * 587 + d[i + 2] * 114) / 1000;

/**
 * Render one page at `dpi` to luminance, in horizontal bands so a 600 dpi A4
 * (~35 M pixels) fits the webview's canvas limits.
 */
async function renderGray(page: PDFPageProxy, dpi: number): Promise<GrayImage> {
	const vp = page.getViewport({ scale: dpi / 72 });
	const W = Math.round(vp.width);
	const H = Math.round(vp.height);
	const out = new Uint8Array(W * H);
	const bandH = Math.max(1, Math.min(H, Math.floor(BAND_PIXELS / W)));
	const c = document.createElement('canvas');
	c.width = W;
	c.height = bandH;
	const ctx = c.getContext('2d', { willReadFrequently: true })!;
	for (let y0 = 0; y0 < H; y0 += bandH) {
		const h = Math.min(bandH, H - y0);
		ctx.setTransform(1, 0, 0, 1, 0, 0);
		ctx.fillStyle = '#fff';
		ctx.fillRect(0, 0, W, bandH);
		await page.render({
			canvas: c,
			canvasContext: ctx,
			viewport: vp,
			transform: [1, 0, 0, 1, 0, -y0],
		}).promise;
		const px = ctx.getImageData(0, 0, W, h).data;
		for (let i = 0, o = y0 * W, n = W * h; i < n; i++) out[o + i] = lum(px, i * 4);
	}
	// Free the band's memory now rather than at the next GC.
	c.width = c.height = 0;
	return { width: W, height: H, lum: out };
}

async function eachPage(
	pdf: Uint8Array,
	fn: (page: PDFPageProxy, n: number, total: number) => Promise<void>,
) {
	const task = pdfjs.getDocument({ data: pdf.slice() });
	const doc = await task.promise;
	try {
		for (let n = 1; n <= doc.numPages; n++) {
			const page = await doc.getPage(n);
			await fn(page, n, doc.numPages);
			page.cleanup();
		}
	} finally {
		await task.destroy();
	}
}

function concat(parts: Uint8Array[]): Uint8Array {
	const data = new Uint8Array(parts.reduce((s, p) => s + p.length, 0));
	let o = 0;
	for (const p of parts) {
		data.set(p, o);
		o += p.length;
	}
	return data;
}

/**
 * Render every page at `dpi` for the printer: clear (pure black/white at the
 * darkness threshold) or plain 8-bit grey.
 */
export async function renderForPrint(
	pdf: Uint8Array,
	opts: { dpi: number; clear: boolean; darkness: Darkness },
	onPage?: (done: number, total: number) => void,
): Promise<RasterJob> {
	const threshold = DARKNESS_THRESHOLD[opts.darkness] ?? DARKNESS_THRESHOLD[3];
	const sizes: [number, number][] = [];
	const parts: Uint8Array[] = [];
	await eachPage(pdf, async (page, n, total) => {
		const img = await renderGray(page, opts.dpi);
		sizes.push([img.width, img.height]);
		parts.push(opts.clear ? toBits(img, threshold) : img.lum);
		onPage?.(n, total);
	});
	return { sizes, data: concat(parts), depth: opts.clear ? 'bits' : 'gray', dpi: opts.dpi };
}

// ------------------------------------------------------------------ receipts

/** Thermal printers print 8 dots a millimetre. */
export const THERMAL_DPI = 203;

/** Thermal dots in `mm` millimetres. */
export const mmToDots = (mm: number) => Math.round((mm * THERMAL_DPI) / 25.4);

/** How a document is laid out on the receipt roll. */
export interface ReceiptLayout {
	/** Printable dots across: 384 for 58 mm paper, 576 for 80 mm. */
	dots: number;
	darkness: Darkness;
	/** "fit": fill the paper width; "actual": keep the size, shrink only when too wide. */
	scale?: 'fit' | 'actual';
	align?: Align;
	/** Blank space on each side, in mm. */
	marginMm?: number;
	/** Blank space before the first line, in mm. */
	topMm?: number;
	/** Cut off blank space above and below what's printed (browser prints are whole A4 pages). */
	trim?: boolean;
	/** Shades as dot patterns (logos, photos) instead of sharp black/white. */
	dither?: boolean;
	/** Text size in "actual" scale, percent (100 = as sent; bigger stops at the paper width). */
	zoom?: number;
	/** Length of each receipt: automatic, exactly `lengthMm` (tickets), or at most `lengthMm`. */
	lengthMode?: 'auto' | 'fixed' | 'max';
	lengthMm?: number;
}

/** Darkness for dithered pictures: higher = darker shades. */
const DITHER_GAMMA: Record<Darkness, number> = { 1: 0.8, 2: 1, 3: 1.2, 4: 1.45, 5: 1.75 };

/**
 * A document as one continuous receipt `dots` wide (384 for 58 mm paper, 576
 * for 80 mm): every page's printed area is cut out of its page (browser
 * prints put a receipt in the corner of an A4 page), sized to the paper,
 * aligned, and stacked. Pure black/white at `darkness` (or dithered).
 */
export async function renderReceipt(pdf: Uint8Array, opts: ReceiptLayout): Promise<RasterJob> {
	const threshold = DARKNESS_THRESHOLD[opts.darkness] ?? DARKNESS_THRESHOLD[3];
	const margin = mmToDots(opts.marginMm ?? 0);
	const usable = Math.max(64, opts.dots - 2 * margin);
	const trim = opts.trim ?? true;
	const pieces: GrayImage[] = [];
	const top = mmToDots(opts.topMm ?? 0);
	if (top > 0)
		pieces.push({ width: opts.dots, height: top, lum: new Uint8Array(opts.dots * top).fill(255) });
	await eachPage(pdf, async (page) => {
		let img = await renderGray(page, THERMAL_DPI);
		let box = inkBox(img, threshold);
		if (!box) return;
		const zoom = Math.max(30, Math.min(300, opts.zoom ?? 100)) / 100;
		const want = opts.scale === 'fit' ? usable : Math.min(usable, Math.round(box.width * zoom));
		if (Math.abs(box.width - want) > 2) {
			// Draw it again at the size it prints, so text stays sharp.
			img = await renderGray(page, (THERMAL_DPI * want) / box.width);
			box = inkBox(img, threshold) ?? box;
		}
		if (!trim) box = { ...box, top: 0, height: img.height };
		pieces.push(
			toLength(
				placeOnRoll(img, box, opts.dots, {
					align: opts.align ?? 'center',
					margin,
					pad: trim ? 8 : 0,
				}),
				opts,
			),
		);
	});
	if (!pieces.length || pieces.every((p) => p.height === top))
		pieces.push({ width: opts.dots, height: 8, lum: new Uint8Array(opts.dots * 8).fill(255) });
	const height = pieces.reduce((s, p) => s + p.height, 0);
	let all: GrayImage = { width: opts.dots, height, lum: concat(pieces.map((p) => p.lum)) };
	if (opts.dither) all = dither(all, DITHER_GAMMA[opts.darkness] ?? 1.2);
	return {
		sizes: [[opts.dots, height]],
		data: toBits(all, opts.dither ? 128 : threshold),
		depth: 'bits',
		dpi: THERMAL_DPI,
	};
}

/** A page's receipt cut to its set length: exactly that long (padded or cut off), or at most that long. */
function toLength(img: GrayImage, opts: ReceiptLayout): GrayImage {
	const mode = opts.lengthMode ?? 'auto';
	const len = mmToDots(opts.lengthMm ?? 0);
	if (mode === 'auto' || len <= 0) return img;
	if (img.height > len) return { width: img.width, height: len, lum: img.lum.slice(0, img.width * len) };
	if (mode === 'fixed' && img.height < len) {
		const lum = new Uint8Array(img.width * len).fill(255);
		lum.set(img.lum);
		return { width: img.width, height: len, lum };
	}
	return img;
}

/** Width in millimetres of the first page (to tell receipts from A4 documents). */
export async function firstPageWidthMm(doc: SourceDoc): Promise<number> {
	if (doc.kind === 'image') return Infinity;
	const d = await PDFDocument.load(doc.bytes, {
		ignoreEncryption: true,
		updateMetadata: false,
	}).catch(() => null);
	const p = d?.getPage(0);
	if (!p) return Infinity;
	const { width, height } = p.getSize();
	const rotated = p.getRotation().angle % 180 !== 0;
	return (rotated ? height : width) / PT_PER_MM;
}

/**
 * The same sheets as pictures: each page rendered at `dpi` and wrapped in a
 * plain PDF (one JPEG per page, classic xref). Old printer firmware that
 * aborts on modern PDFs (transparency, embedded fonts, object streams)
 * prints these like a scan.
 */
export async function flattenForPrint(pdf: Uint8Array, dpi?: number): Promise<Uint8Array> {
	const src = await PDFDocument.load(pdf);
	// ~2 MB a page at 300 dpi: long documents go at 200 to stay quick to send.
	dpi ??= src.getPageCount() > 10 ? 200 : 300;
	const sizes = src.getPages().map((p) => p.getSize());
	const out = await PDFDocument.create();
	out.setProducer('DragonPrinter');
	const images = await rasterize(pdf, dpi, undefined, 0.9);
	for (let i = 0; i < images.length; i++) {
		const { width, height } = sizes[i];
		const img = await out.embedJpg(images[i].bytes);
		out.addPage([width, height]).drawImage(img, { x: 0, y: 0, width, height });
	}
	return out.save({ useObjectStreams: false });
}
