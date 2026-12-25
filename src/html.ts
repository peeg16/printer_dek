// HTML documents (what a web POS prints) turned into a picture at the
// printer's width, so they go through the same receipt / page printing as a
// PDF or image.
//
// Safety: the HTML comes from another program. It is cleaned first (no
// scripts, frames, plugins, event handlers or javascript: links), laid out in
// a sandboxed frame where scripts can't run, and its images and stylesheets
// are fetched by DragonPrinter only from the site that sent it, then embedded.
import { toBlob, toCanvas } from 'html-to-image';
import { api } from './api';

/** Elements that never belong in a printed receipt. */
const DROP = 'script,iframe,frame,frameset,object,embed,applet,base,noscript,template,link:not([rel~="stylesheet"]),meta[http-equiv]';

const decoder = new TextDecoder();

/** `url` resolved against `base`, or null when it can't be. */
function resolve(url: string, base: string | null): string | null {
	try {
		return new URL(url, base ?? undefined).href;
	} catch {
		return null;
	}
}

/** Fetch an image or stylesheet the receipt uses (same site only) as a data: URL. */
async function embed(url: string, site: string | null): Promise<string | null> {
	if (!site || /^data:/i.test(url)) return null;
	try {
		const a = await api.fetchAsset(url, site);
		return `data:${a.mime};base64,${a.data}`;
	} catch {
		return null;
	}
}

/** The HTML, cleaned, with its images and stylesheets embedded. */
async function prepare(html: string, site: string | null, receipt = false): Promise<string> {
	const doc = new DOMParser().parseFromString(html, 'text/html');
	doc.querySelectorAll(DROP).forEach((el) => el.remove());
	doc.querySelectorAll('*').forEach((el) => {
		for (const attr of [...el.attributes]) {
			const name = attr.name.toLowerCase();
			if (name.startsWith('on')) el.removeAttribute(attr.name);
			else if (/^\s*javascript:/i.test(attr.value)) el.removeAttribute(attr.name);
		}
	});
	// Images: same-site ones embedded; others dropped (they couldn't be drawn anyway).
	await Promise.all(
		[...doc.querySelectorAll('img[src]')].map(async (img) => {
			const src = img.getAttribute('src') ?? '';
			if (/^data:/i.test(src)) return;
			const abs = resolve(src, site);
			const data = abs ? await embed(abs, site) : null;
			if (data) img.setAttribute('src', data);
			else img.remove();
		}),
	);
	img_srcset_off(doc);
	// Stylesheets: same-site ones inlined as <style>.
	await Promise.all(
		[...doc.querySelectorAll('link[rel~="stylesheet"][href]')].map(async (link) => {
			const abs = resolve(link.getAttribute('href') ?? '', site);
			const data = abs ? await embed(abs, site) : null;
			if (data) {
				const css = decoder.decode(Uint8Array.from(atob(data.split(',')[1] ?? ''), (c) => c.charCodeAt(0)));
				const style = doc.createElement('style');
				style.textContent = css;
				link.replaceWith(style);
			} else link.remove();
		}),
	);
	// Receipt paper is black dots only: screen tricks like "filter: contrast(200%)"
	// (made for browser printing) turn every grey text edge black and thicken
	// the letters. Print the page's own black and white, as designed.
	const clean = doc.createElement('style');
	clean.textContent = '*,*::before,*::after{filter:none!important;text-shadow:none!important;-webkit-font-smoothing:antialiased!important}';
	doc.head.appendChild(clean);
	if (receipt) {
		// Watermarks are removed outright, not just hidden.
		doc.querySelectorAll('.watermark,[class*="watermark" i],[id*="watermark" i]').forEach((el) => el.remove());
		// Thermal printers have no grey: all text pure black at regular weight
		// (bold small digits fill in: 0 looks like 8), and see-through watermarks
		// ("ORIGINAL"/"DUPLICATE") are left out: they only print as blots.
		const thermal = doc.createElement('style');
		thermal.textContent =
			'*,*::before,*::after{color:#000!important;font-weight:normal!important}' +
			'.watermark,[class*="watermark" i],[id*="watermark" i]{display:none!important}';
		doc.head.appendChild(thermal);
	}
	return '<!doctype html>' + doc.documentElement.outerHTML;
}

function img_srcset_off(doc: Document) {
	doc.querySelectorAll('img[srcset],source').forEach((el) => {
		el.removeAttribute('srcset');
		if (el.tagName === 'SOURCE') el.remove();
	});
}

/**
 * Draw an HTML document as a PNG laid out `width` pixels wide (the printer's
 * dots for receipts) at twice that resolution, as tall as its content.
 */
/** Black-and-white cut-off per receipt darkness (1 lightest … 5 darkest).
 *  Rendered HTML is sharp, so a balanced cut keeps letters thin and drops
 *  light-grey decoration (watermarks, shading) instead of printing it as blots. */
const HTML_THRESHOLD: Record<number, number> = { 1: 130, 2: 145, 3: 160, 4: 170, 5: 178 };

export interface ReceiptTarget {
	/** Printable dots across the roll (paper width minus side margins). */
	dots: number;
	/** Receipt darkness 1–5. */
	darkness: number;
}

/**
 * Draw an HTML receipt.
 * - `receipt` given: laid out at the width the content needs (nothing cut off),
 *   drawn once at exactly the printer's dot width, and turned into pure
 *   black and white, ready for a thermal printer.
 * - otherwise: drawn at `width` CSS pixels (wider if the content needs it), twice
 *   the resolution, in grey, for normal printers.
 */
export async function htmlToPng(
	htmlBytes: Uint8Array,
	width: number,
	site: string | null,
	receipt?: ReceiptTarget,
): Promise<Uint8Array> {
	const html = await prepare(decoder.decode(htmlBytes), site, !!receipt);
	const frame = document.createElement('iframe');
	// Same origin so the page can be read for drawing; no scripts run inside.
	frame.setAttribute('sandbox', 'allow-same-origin');
	frame.setAttribute('aria-hidden', 'true');
	frame.style.cssText = `position:fixed;left:-20000px;top:0;width:${width}px;height:10px;border:0;visibility:hidden;`;
	document.body.appendChild(frame);
	try {
		await new Promise<void>((done) => {
			frame.onload = () => done();
			frame.srcdoc = html;
		});
		const doc = frame.contentDocument;
		if (!doc?.body) throw new Error('the HTML has no content');
		await doc.fonts?.ready;
		await Promise.all(
			[...doc.images].map((img) => (img.complete ? null : new Promise((res) => (img.onload = img.onerror = res)))),
		);
		doc.body.style.background = '#fff';
		const root = doc.documentElement;
		// Bills are often wider than a 58 mm roll: lay them out at the width the
		// content needs, so no column or amount is cut off, then scale to fit.
		const needed = Math.max(width, root.scrollWidth, doc.body.scrollWidth);
		if (needed > width) {
			frame.style.width = `${needed}px`;
			await new Promise((r) => requestAnimationFrame(() => r(null)));
		}
		const w = Math.max(width, root.scrollWidth);
		const height = Math.max(doc.body.scrollHeight, root.scrollHeight, 1);
		frame.style.height = `${height}px`;
		if (!receipt) {
			const blob = await toBlob(root, { backgroundColor: '#ffffff', pixelRatio: 2, width: w, height });
			if (!blob) throw new Error("couldn't draw the HTML");
			return new Uint8Array(await blob.arrayBuffer());
		}
		// Drawn straight at the printer's resolution: text is rasterised once,
		// sharp, instead of being drawn big and shrunk (which blurs it).
		const scale = Math.min(1, receipt.dots / w);
		const canvas = await toCanvas(root, { backgroundColor: '#ffffff', pixelRatio: scale, width: w, height });
		const ctx = canvas.getContext('2d', { willReadFrequently: true });
		if (!ctx) throw new Error("couldn't draw the HTML");
		const img = ctx.getImageData(0, 0, canvas.width, canvas.height);
		const px = img.data;
		const cut = HTML_THRESHOLD[receipt.darkness] ?? HTML_THRESHOLD[3];
		for (let i = 0; i < px.length; i += 4) {
			// Transparent counts as paper.
			const a = px[i + 3] / 255;
			const l = (0.299 * px[i] + 0.587 * px[i + 1] + 0.114 * px[i + 2]) * a + 255 * (1 - a);
			const v = l < cut ? 0 : 255;
			px[i] = px[i + 1] = px[i + 2] = v;
			px[i + 3] = 255;
		}
		ctx.putImageData(img, 0, 0);
		const blob = await new Promise<Blob | null>((r) => canvas.toBlob(r, 'image/png'));
		canvas.width = canvas.height = 0;
		if (!blob) throw new Error("couldn't draw the HTML");
		return new Uint8Array(await blob.arrayBuffer());
	} finally {
		frame.remove();
	}
}

/** Is this document HTML (sent by a web POS)? */
export const isHtml = (mime: string | null | undefined) => (mime ?? '').toLowerCase() === 'text/html';
