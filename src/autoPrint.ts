// Automatic printing: documents that other programs send (print service,
// virtual printers) are printed on the printer chosen for their queue, with
// that printer's saved settings, the way a driver would.
//
// One queue, the POS printer ("receipts"): a thermal receipt printer
// (ESC/POS), or a laser printer in receipt layout (actual size, at the top).
// Every job prints there, whatever queue it names. The "documents" id is only
// kept so settings and logs saved by older versions still read.
import { PDFDocument, rgb, StandardFonts } from 'pdf-lib';
import { api, Device, PrintCaps, RemoteJob, Link, Port } from './api';
import {
	A4,
	compose,
	Darkness,
	fromBytes,
	mmToDots,
	Orientation,
	papersFrom,
	renderReceipt,
	ScaleMode,
} from './printing';
import { Align } from './raster';
import { sendToPrinter } from './sendJob';
import { storageGet, storageSet } from './storage';
import { htmlToPng, isHtml } from './html';

export type QueueId = 'documents' | 'receipts';
/** The queues shown and printed to: only the POS printer. */
export const QUEUES: QueueId[] = ['receipts'];
export type Quality = 'draft' | 'normal' | 'high';
const QUALITY: Record<Quality, number> = { draft: 3, normal: 4, high: 5 };

/** A network/USB printer DragonPrinter prints to over IPP, with driver-like settings. */
export interface IppProfile {
	kind: 'ipp';
	device: Device;
	name: string;
	copies: number;
	/** IPP media name; null = the printer's default (else A4). */
	media: string | null;
	orientation: Orientation;
	quality: Quality;
	scale: ScaleMode;
	position: 'center' | 'top';
	/** sides keyword when the printer can print both sides. */
	sides: string;
	/** print-color-mode; "auto" sends nothing. */
	colorMode: 'auto' | 'monochrome' | 'color';
	clear: boolean;
	darkness: Darkness;
}

/** A thermal receipt printer (ESC/POS on a TCP port, usually 9100). */
export interface ThermalProfile {
	kind: 'thermal';
	host: string;
	port: number;
	name: string;
	/** Connected to this computer (USB, serial, installed printer) instead of the network. */
	link?: Link | null;
	/** Paper roll width. */
	/** Paper roll width in mm (58, 76, 80, 104, 112 or any other). */
	paperMm: number;
	/** Printable dots across: 384 for 58 mm, 576 for 80 mm (some printers: 512). */
	dots: number;
	copies: number;
	darkness: Darkness;
	cut: boolean;
	/** Cut right through instead of leaving a small tab. */
	fullCut: boolean;
	/** Blank lines before the cut. */
	feed: number;
	/** "fit": fill the paper width; "actual": keep the bill's size (shrunk only when too wide). */
	scale: 'fit' | 'actual';
	align: Align;
	/** Blank space on each side, mm. */
	marginMm: number;
	/** Blank space before the first line, mm. */
	topMm: number;
	/** Cut off blank space above and below the bill. */
	trim: boolean;
	/** Logos and pictures in shades (dot patterns) instead of sharp black/white. */
	dither: boolean;
	/** Open the cash drawer with each receipt. */
	drawer: boolean;
	/** Text size in percent when the size is "actual" (100 = as the POS sends it). */
	zoom: number;
	/** Receipt length: automatic, fixed (tickets) or a maximum. */
	lengthMode: 'auto' | 'fixed' | 'max';
	lengthMm: number;
}

export type PrinterProfile = IppProfile | ThermalProfile;

export interface AutoPrintSettings {
	/** Run the HTTP print service. */
	enabled: boolean;
	port: number;
	apiKey: string;
	/** Accept HTTP documents from other computers on the network. */
	allowLan: boolean;
	/** Run the virtual network printers ("DragonPrinter Documents", "DragonPrinter Receipts"). */
	virtualEnabled: boolean;
	virtualPort: number;
	queues: Record<QueueId, PrinterProfile | null>;
	/** Hold documents from POS/other programs on the "POS jobs" page until someone presses Print. */
	askBeforePrint: boolean;
	/** Bills from a POS on another network, through the cloud relay. */
	cloud: CloudSettings;
	/** Web sites (e.g. https://pos.example.com) allowed to print here without the API key. */
	allowedSites: string[];
	/** POS-ready defaults applied once: print service on, start with the computer. */
	posDefaults?: boolean;
}

/** The cloud relay: this location's DragonPrinter collects bills from it. */
export interface CloudSettings {
	enabled: boolean;
	/** The relay's address, e.g. https://your-site.vercel.app */
	server: string;
	/** This location's connection key (starts with dp_). */
	key: string;
}

/** The relay that also serves the download page. */
export const DEFAULT_CLOUD_SERVER = 'https://printerdek-c545.vercel.app';

export const DEFAULT_PORT = 5051;
export const DEFAULT_VIRTUAL_PORT = 8631;

/** Printable dots across for a roll width (203 dpi printers): the usual values, else width less 8 mm. */
export function dotsFor(mm: number): number {
	const known: Record<number, number> = { 58: 384, 76: 512, 80: 576, 104: 832, 112: 832 };
	if (known[mm]) return known[mm];
	return Math.max(128, Math.min(1024, Math.floor(((mm - 8) * 8) / 8) * 8));
}

export function ippProfile(device: Device, name: string, queue: QueueId): IppProfile {
	return {
		kind: 'ipp',
		device,
		name,
		copies: 1,
		media: null,
		orientation: 'auto',
		quality: 'high',
		// Receipts on a laser: actual size at the top; documents: fit the paper.
		scale: queue === 'receipts' ? 'shrink' : 'fit',
		position: queue === 'receipts' ? 'top' : 'center',
		sides: 'one-sided',
		colorMode: 'auto',
		clear: true,
		darkness: 3,
	};
}

export function thermalProfile(host: string, port = 9100, name?: string): ThermalProfile {
	return {
		kind: 'thermal',
		host,
		port,
		name: name ?? `Receipt printer ${host}`,
		paperMm: 80,
		dots: 576,
		copies: 1,
		darkness: 3,
		cut: true,
		fullCut: false,
		feed: 4,
		scale: 'actual',
		align: 'center',
		marginMm: 0,
		topMm: 0,
		trim: true,
		dither: false,
		drawer: false,
		zoom: 100,
		lengthMode: 'auto',
		lengthMm: 100,
	};
}

/**
 * A receipt printer connected to this computer. 58 mm models (most names say
 * "58") get the narrow roll; everything else 80 mm (changeable in settings).
 */
export function localThermalProfile(port: Port): ThermalProfile {
	const narrow = /58/.test(port.label);
	return {
		...thermalProfile(`${port.kind}:${port.label}`, 0, port.label),
		link: port.link,
		paperMm: narrow ? 58 : 80,
		dots: narrow ? 384 : 576,
	};
}

/** A saved thermal profile with settings added since it was saved filled in. */
export function withThermalDefaults(p: ThermalProfile): ThermalProfile {
	return { ...thermalProfile(p.host, p.port, p.name), ...p };
}

/** The receipt layout a thermal profile prints with. */
export const receiptLayout = (p: ThermalProfile) => ({
	dots: p.dots,
	darkness: p.darkness,
	scale: p.scale,
	align: p.align,
	marginMm: p.marginMm,
	topMm: p.topMm,
	trim: p.trim,
	dither: p.dither,
	zoom: p.zoom,
	lengthMode: p.lengthMode,
	lengthMm: p.lengthMm,
});

export function newApiKey(): string {
	const b = new Uint8Array(24);
	crypto.getRandomValues(b);
	return Array.from(b, (x) => x.toString(16).padStart(2, '0')).join('');
}

const KEY = 'autoPrint';

/** Settings saved by the first version (one printer, a few options). */
interface LegacySettings {
	device?: Device | null;
	deviceName?: string | null;
	copies?: number;
	media?: string | null;
	fit?: boolean;
	clear?: boolean;
	darkness?: Darkness;
}

export function loadAutoPrint(): AutoPrintSettings {
	let saved: Partial<AutoPrintSettings> & LegacySettings = {};
	try {
		saved = JSON.parse(storageGet(KEY) ?? '{}');
	} catch {
		/* defaults */
	}
	const queues: Record<QueueId, PrinterProfile | null> = {
		documents: null,
		receipts: null,
		...saved.queues,
	};
	if (!saved.queues && saved.device) {
		queues.documents = {
			...ippProfile(saved.device, saved.deviceName ?? saved.device.host, 'documents'),
			copies: saved.copies ?? 1,
			media: saved.media ?? null,
			scale: saved.fit === false ? 'actual' : 'fit',
			clear: saved.clear ?? true,
			darkness: saved.darkness ?? 3,
		};
	}
	// Only the POS printer is kept: a printer saved for documents alone becomes it.
	if (!queues.receipts && queues.documents) queues.receipts = queues.documents;
	queues.documents = null;
	const pos = queues.receipts;
	if (pos?.kind === 'thermal') queues.receipts = withThermalDefaults(pos);
	const s: AutoPrintSettings = {
		enabled: saved.enabled ?? false,
		port: saved.port ?? DEFAULT_PORT,
		apiKey: saved.apiKey ?? '',
		allowLan: saved.allowLan ?? false,
		virtualEnabled: saved.virtualEnabled ?? false,
		virtualPort: saved.virtualPort ?? DEFAULT_VIRTUAL_PORT,
		queues,
		askBeforePrint: saved.askBeforePrint ?? false,
		cloud: { enabled: false, server: DEFAULT_CLOUD_SERVER, key: '', ...saved.cloud },
		allowedSites: saved.allowedSites ?? [],
		posDefaults: saved.posDefaults ?? false,
	};
	// Ready for a POS with no setup: the print service (this computer only)
	// is on, once; it can still be turned off afterwards.
	if (!s.posDefaults) {
		s.enabled = true;
		s.posDefaults = true;
		s.apiKey ||= newApiKey();
		saveAutoPrint(s);
	}
	if (!s.apiKey || !saved.queues) {
		s.apiKey ||= newApiKey();
		saveAutoPrint(s);
	}
	return s;
}

export function saveAutoPrint(s: AutoPrintSettings) {
	storageSet(KEY, JSON.stringify(s));
}

/** Saved from outside the Auto print screen: tell open screens to reload. */
export const SETTINGS_EVENT = 'autoprint-settings';

/** Change saved settings and let every open screen know. */
export function patchAutoPrint(patch: Partial<AutoPrintSettings>): AutoPrintSettings {
	const next = { ...loadAutoPrint(), ...patch };
	saveAutoPrint(next);
	window.dispatchEvent(new CustomEvent(SETTINGS_EVENT));
	return next;
}

/** Make a printer the default for a queue. */
export function setDefaultPrinter(queue: QueueId, p: PrinterProfile): AutoPrintSettings {
	const s = loadAutoPrint();
	return patchAutoPrint({ queues: { ...s.queues, [queue]: p } });
}

export const serviceConfig = (s: AutoPrintSettings) => ({
	port: s.port,
	apiKey: s.apiKey,
	allowLan: s.allowLan,
});
export const hasPrinter = (s: AutoPrintSettings) => QUEUES.some((q) => s.queues[q]);

// ------------------------------------------------------------------ job log

export interface JobLogEntry {
	at: number;
	name: string;
	from: string;
	queue?: QueueId;
	ok: boolean;
	pages: number | null;
	jobId: number | null;
	message: string | null;
}

const LOG_KEY = 'autoPrintLog';
const LOG_MAX = 30;

export function loadJobLog(): JobLogEntry[] {
	try {
		return JSON.parse(storageGet(LOG_KEY) ?? '[]') as JobLogEntry[];
	} catch {
		return [];
	}
}

export function addJobLog(e: JobLogEntry): JobLogEntry[] {
	const next = [e, ...loadJobLog()].slice(0, LOG_MAX);
	storageSet(LOG_KEY, JSON.stringify(next));
	window.dispatchEvent(new CustomEvent('autoprint-log'));
	return next;
}

// ------------------------------------------------------------------ printing

export class NoPrinterError extends Error {
	code = 'autoprint_no_printer';
	params = {};
	constructor() {
		super('no printer chosen for automatic printing');
	}
}

/** Which queue a document goes to: always the POS printer, once one is chosen. */
export function pickQueue(s: AutoPrintSettings): QueueId {
	if (s.queues.receipts) return 'receipts';
	throw new NoPrinterError();
}

/** A document as the receipt raster a thermal profile prints (also the preview). */
export async function receiptRaster(
	p: ThermalProfile,
	name: string,
	bytes: Uint8Array,
	pages?: string | null,
) {
	const doc = await fromBytes(name, bytes);
	// Keep the receipt's own size; only the selected pages.
	const one = await compose([doc], {
		range: pages ?? '',
		perSheet: 1,
		orientation: 'auto',
		rotate: 0,
		fit: false,
		scale: 'actual',
		borders: false,
		paper: A4,
		keepPageSize: true,
	});
	return { raster: await renderReceipt(one.pdf, receiptLayout(p)), pages: one.pages };
}

/** A document laid out on paper the way an IPP profile prints it (also the preview). */
export async function documentLayout(
	p: IppProfile,
	caps: PrintCaps,
	name: string,
	bytes: Uint8Array,
	pages?: string | null,
) {
	const doc = await fromBytes(name, bytes);
	const papers = papersFrom(caps.media);
	const paper =
		papers.find((x) => x.media === p.media) ??
		papers.find((x) => x.media === caps.mediaDefault) ??
		papers.find((x) => x.label === 'A4') ??
		A4;
	const composed = await compose([doc], {
		range: pages ?? '',
		perSheet: 1,
		orientation: p.orientation,
		rotate: 0,
		fit: p.scale === 'fit',
		scale: p.scale,
		align: p.position,
		borders: false,
		paper,
	});
	return { composed, paper };
}

/** Print one document with a printer profile. */
export async function printWithProfile(
	p: PrinterProfile,
	name: string,
	bytes: Uint8Array,
	opts: { copies?: number | null; pages?: string | null } = {},
): Promise<{ jobId: number | null; pages: number }> {
	const copies = Math.max(1, Math.min(99, opts.copies ?? p.copies));
	if (p.kind === 'thermal') {
		const { raster, pages } = await receiptRaster(p, name, bytes, opts.pages);
		await api.printEscpos(
			{
				host: p.host,
				port: p.port,
				link: p.link ?? null,
				copies,
				feed: p.feed,
				cut: p.cut,
				fullCut: p.fullCut,
				drawer: p.drawer,
			},
			raster,
		);
		return { jobId: null, pages };
	}
	const caps = await api.printCaps(p.device);
	const { composed } = await documentLayout(p, caps, name, bytes, opts.pages);
	const colorMode =
		p.colorMode !== 'auto' && caps.colorModes.includes(p.colorMode) ? p.colorMode : undefined;
	const sides = p.sides !== 'one-sided' && caps.sides.includes(p.sides) ? p.sides : undefined;
	const jobId = await sendToPrinter(
		p.device,
		caps,
		composed.pdf,
		{
			jobName: name,
			copies: Math.min(caps.copiesMax, copies),
			printQuality: QUALITY[p.quality],
			colorMode,
			sides,
		},
		{ clear: p.clear, darkness: p.darkness },
	);
	return { jobId, pages: composed.sheets };
}

const errorMessage = (e: unknown) =>
	e instanceof Error
		? e.message
		: typeof e === 'object' && e && 'message' in e
			? String(e.message)
			: String(e);

/**
 * Print a remote job whose document was already taken, on the given printer,
 * and answer its sender. `retry`: on failure the sender keeps waiting (the
 * job stays under the bell for another printer) instead of getting the error.
 */
export async function printRemoteJob(
	job: RemoteJob,
	bytes: Uint8Array,
	queue: QueueId,
	p: PrinterProfile,
	opts: { retry?: boolean } = {},
): Promise<JobLogEntry> {
	try {
		const { jobId, pages } = await printWithProfile(p, job.name, bytes, {
			copies: job.copies,
			pages: job.pages,
		});
		await api.remoteJobFinish(job.id, { ok: true, jobId, pages, message: null }).catch(() => {});
		const entry = {
			at: Date.now(),
			name: job.name,
			from: job.from,
			queue,
			ok: true,
			pages,
			jobId,
			message: null,
		};
		addJobLog(entry);
		return entry;
	} catch (e) {
		if (!opts.retry) return failRemoteJob(job, errorMessage(e));
		const entry = {
			at: Date.now(),
			name: job.name,
			from: job.from,
			queue,
			ok: false,
			pages: null,
			jobId: null,
			message: errorMessage(e),
		};
		addJobLog(entry);
		return entry;
	}
}

/** Answer a remote job's sender with an error (or "canceled") and log it. */
export async function failRemoteJob(job: RemoteJob, message: string): Promise<JobLogEntry> {
	await api
		.remoteJobFinish(job.id, { ok: false, jobId: null, pages: null, message })
		.catch(() => {});
	const entry = {
		at: Date.now(),
		name: job.name,
		from: job.from,
		ok: false,
		pages: null,
		jobId: null,
		message,
	};
	addJobLog(entry);
	return entry;
}

// ------------------------------------------------------------------ jobs waiting for a yes/no

/** A POS job held on the "POS jobs" page until someone prints or cancels it. */
export interface WaitingJob {
	job: RemoteJob;
	bytes: Uint8Array;
	/** The queue it belongs to (its default printer is preselected). */
	queue: QueueId;
	at: number;
}

/** Why a POS job waits under the bell instead of printing by itself. */
export type HoldReason = 'noDefault' | 'ask' | 'failed';

export type Received =
	| { held: false; entry: JobLogEntry }
	| { held: true; waiting: WaitingJob; reason: HoldReason; message: string | null };

/**
 * A job from the POS: printed straight away on the default printer; held
 * under the bell when there is no default yet, "always ask" is on, or the
 * default printer couldn't print it (so another one can be picked).
 */
export async function receiveRemoteJob(job: RemoteJob): Promise<Received> {
	let bytes: Uint8Array = await api.remoteJobTake(job.id);
	const s = loadAutoPrint();
	const p = s.queues.receipts;
	// HTML from a web POS: drawn once, at the POS printer's width (one pixel a
	// dot on a receipt printer; 80 mm worth otherwise), then printed like a picture.
	if (isHtml(job.mime)) {
		const site = job.base ?? job.site ?? null;
		bytes =
			p?.kind === 'thermal'
				? await htmlToPng(bytes, p.dots, site, {
						dots: Math.max(64, p.dots - 2 * mmToDots(p.marginMm ?? 0)),
						darkness: p.darkness,
					})
				: await htmlToPng(bytes, 576, site);
	}
	const waiting: WaitingJob = { job, bytes, queue: 'receipts', at: Date.now() };
	if (!p) return { held: true, waiting, reason: 'noDefault', message: null };
	if (s.askBeforePrint) return { held: true, waiting, reason: 'ask', message: null };
	const entry = await printRemoteJob(job, bytes, 'receipts', p, { retry: true });
	return entry.ok
		? { held: false, entry }
		: { held: true, waiting, reason: 'failed', message: entry.message };
}

// ------------------------------------------------------------------ test pages

const grey = (v: number) => rgb(v, v, v);

/**
 * A sample bill drawn the way web billing pages usually are: grey text,
 * light rules, small type. With clear print it should come out solid black.
 */
export async function sampleBill(): Promise<Uint8Array> {
	const pdf = await PDFDocument.create();
	pdf.setProducer('DragonPrinter');
	const page = pdf.addPage([A4.w, A4.h]);
	const font = await pdf.embedFont(StandardFonts.Helvetica);
	const bold = await pdf.embedFont(StandardFonts.HelveticaBold);
	const L = 56;
	const R = A4.w - 56;
	let y = A4.h - 72;
	const text = (s: string, x: number, size: number, f = font, c = grey(0.2)) =>
		page.drawText(s, { x, y, size, font: f, color: c });
	const right = (s: string, size: number, f = font, c = grey(0.2)) =>
		page.drawText(s, { x: R - f.widthOfTextAtSize(s, size), y, size, font: f, color: c });

	text('TAX INVOICE', L, 20, bold);
	right('DragonPrinter test print', 9, font, grey(0.55));
	y -= 22;
	text('Bill no. 1042  ·  ' + new Date().toLocaleDateString(), L, 10, font, grey(0.4));
	y -= 30;
	page.drawRectangle({ x: L, y: y - 6, width: R - L, height: 20, color: grey(0.93) });
	text('Item', L + 6, 9, bold, grey(0.3));
	right('Amount', 9, bold, grey(0.3));
	y -= 24;
	const rows: [string, string][] = [
		['Black toner cartridge 88A', '4,250.00'],
		['A4 paper, 500 sheets (x2)', '1,180.00'],
		['Service visit', '600.00'],
		['Delivery', '150.00'],
	];
	for (const [item, amount] of rows) {
		text(item, L + 6, 10, font, grey(0.33));
		right(amount, 10, font, grey(0.33));
		y -= 8;
		page.drawLine({ start: { x: L, y }, end: { x: R, y }, thickness: 0.4, color: grey(0.8) });
		y -= 14;
	}
	y -= 6;
	text('Total', L + 6, 12, bold, grey(0.15));
	right('6,180.00', 12, bold, grey(0.15));
	y -= 36;
	for (const [size, shade] of [
		[7, 0.6],
		[8, 0.5],
		[9, 0.4],
		[10, 0.3],
	] as const) {
		text(
			`Sample text at ${size} pt in ${Math.round(shade * 100)}% grey - 0123456789 ABCDEFG abcdefg`,
			L,
			size,
			font,
			grey(shade),
		);
		y -= size + 8;
	}
	y -= 10;
	text('Thank you for your business.', L, 9, font, grey(0.5));
	return pdf.save();
}

/** A sample 80 mm POS receipt, like a web POS prints from the browser. */
export async function sampleReceipt(): Promise<Uint8Array> {
	const W = 80 * (72 / 25.4);
	const pdf = await PDFDocument.create();
	pdf.setProducer('DragonPrinter');
	const page = pdf.addPage([W, 200 * (72 / 25.4)]);
	const font = await pdf.embedFont(StandardFonts.Helvetica);
	const bold = await pdf.embedFont(StandardFonts.HelveticaBold);
	const L = 12;
	const R = W - 12;
	let y = page.getHeight() - 24;
	const center = (s: string, size: number, f = font, c = grey(0.25)) =>
		page.drawText(s, { x: (W - f.widthOfTextAtSize(s, size)) / 2, y, size, font: f, color: c });
	const line = (l: string, r: string, size = 8, f = font, c = grey(0.3)) => {
		page.drawText(l, { x: L, y, size, font: f, color: c });
		page.drawText(r, { x: R - f.widthOfTextAtSize(r, size), y, size, font: f, color: c });
	};
	center('DRAGONPRINTER STORE', 12, bold, grey(0.1));
	y -= 14;
	center('Test receipt · ' + new Date().toLocaleString(), 7, font, grey(0.45));
	y -= 18;
	for (const [item, price] of [
		['Coffee x2', '240.00'],
		['Sandwich', '180.00'],
		['Water 500 ml', '30.00'],
	]) {
		line(item, price);
		y -= 13;
	}
	page.drawLine({
		start: { x: L, y: y + 4 },
		end: { x: R, y: y + 4 },
		thickness: 0.5,
		color: grey(0.6),
		dashArray: [2, 2],
	});
	y -= 10;
	line('TOTAL', '450.00', 11, bold, grey(0.1));
	y -= 20;
	center('Thank you! Please come again.', 8, font, grey(0.5));
	return pdf.save();
}
