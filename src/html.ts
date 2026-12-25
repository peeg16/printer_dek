// HTML documents (what a web POS prints) turned into a picture at the
// printer's width, so they go through the same receipt / page printing as a
// PDF or image.
//
// Safety: the HTML comes from another program. It is cleaned first (no
// scripts, frames, plugins, event handlers or javascript: links), laid out in
// a sandboxed frame where scripts can't run, and its images and stylesheets
// are fetched by DragonPrinter only from the site that sent it, then embedded.
import { toBlob } from 'html-to-image';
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
async function prepare(html: string, site: string | null): Promise<string> {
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
	return '<!doctype html>' + doc.documentElement.outerHTML;
}

function img_srcset_off(doc: Document) {
	doc.querySelectorAll('img[srcset],source').forEach((el) => {
		el.removeAttribute('srcset');
		if (el.tagName === 'SOURCE') el.remove();
	});
}

/**
 * Draw an HTML document as a PNG exactly `width` pixels wide (one pixel per
 * printer dot for receipts), as tall as its content.
 */
export async function htmlToPng(htmlBytes: Uint8Array, width: number, site: string | null): Promise<Uint8Array> {
	const html = await prepare(decoder.decode(htmlBytes), site);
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
		const height = Math.max(doc.body.scrollHeight, doc.documentElement.scrollHeight, 1);
		frame.style.height = `${height}px`;
		const blob = await toBlob(doc.body, { backgroundColor: '#ffffff', pixelRatio: 1, width, height });
		if (!blob) throw new Error("couldn't draw the HTML");
		return new Uint8Array(await blob.arrayBuffer());
	} finally {
		frame.remove();
	}
}

/** Is this document HTML (sent by a web POS)? */
export const isHtml = (mime: string | null | undefined) => (mime ?? '').toLowerCase() === 'text/html';
