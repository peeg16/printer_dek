import { describe, expect, it, vi } from 'vitest';
import {
	AutoPrintSettings,
	ippProfile,
	loadAutoPrint,
	pickQueue,
	ThermalProfile,
	thermalProfile,
	withThermalDefaults,
} from './autoPrint';
import { storageSet } from './storage';
import { printerChoices } from './views/PosJobs';
import type { Discovered } from './api';

const laser = ippProfile({ host: 'hp.local', hints: {} }, 'HP', 'documents');
const settings = (q: Partial<AutoPrintSettings['queues']>): AutoPrintSettings => ({
	enabled: true,
	port: 5051,
	apiKey: 'k',
	allowLan: false,
	virtualEnabled: true,
	virtualPort: 8631,
	queues: { documents: null, receipts: null, ...q },
	askBeforePrint: true,
	cloud: { enabled: false, server: '', key: '' },
	allowedSites: [],
	posDefaults: true,
});

describe('printerChoices', () => {
	const t = (k: string, p?: Record<string, string | number>) =>
		k === 'pos.defaultLabel' ? `${p!.name} (default)` : k;
	const found: Discovered[] = [
		{
			host: 'hp.local',
			name: 'HP',
			addresses: [],
			scanner: false,
			printer: true,
			esclRoot: null,
			ippResource: null,
		},
		{
			host: 'canon.local',
			name: 'Canon',
			addresses: [],
			scanner: false,
			printer: true,
			esclRoot: null,
			ippResource: null,
		},
		{
			host: '10.0.0.9',
			name: '10.0.0.9',
			addresses: [],
			scanner: false,
			printer: false,
			esclRoot: null,
			ippResource: null,
			rawOnly: true,
		},
		{
			host: 'scan.local',
			name: 'Scanner',
			addresses: [],
			scanner: true,
			printer: false,
			esclRoot: null,
			ippResource: null,
		},
	];

	it("lists the queue's default first, then every found printer once", () => {
		const s = settings({ documents: laser, receipts: thermalProfile('10.0.0.9', 9100, 'Till') });
		const c = printerChoices(s, 'receipts', found, t);
		expect(c.map((x) => x.label)).toEqual(['Till (default)', 'HP', 'Canon']);
		expect(c[2].profile).toMatchObject({ kind: 'ipp', position: 'top' });
	});

	it('offers found printers when nothing is set yet', () => {
		expect(printerChoices(settings({}), 'documents', found, t).map((x) => x.label)).toEqual([
			'HP',
			'Canon',
			'10.0.0.9 · auto.thermal',
		]);
	});
});

describe('pickQueue', () => {
	it('sends every job to the POS printer, whatever queue it names', () => {
		expect(pickQueue(settings({ receipts: thermalProfile('10.0.0.9') }))).toBe('receipts');
		expect(() => pickQueue(settings({}))).toThrow(
			expect.objectContaining({ code: 'autoprint_no_printer' }),
		);
	});

	it('turns a printer saved only for documents into the POS printer', () => {
		const mem = new Map<string, string>();
		vi.stubGlobal('localStorage', {
			getItem: (k: string) => mem.get(k) ?? null,
			setItem: (k: string, v: string) => mem.set(k, v),
		});
		storageSet('autoPrint', JSON.stringify({ queues: { documents: laser, receipts: null } }));
		expect(loadAutoPrint().queues).toEqual({ documents: null, receipts: laser });
		const till = thermalProfile('10.0.0.9');
		storageSet('autoPrint', JSON.stringify({ queues: { documents: laser, receipts: till } }));
		expect(loadAutoPrint().queues).toEqual({ documents: null, receipts: till });
		vi.unstubAllGlobals();
	});

	it('receipt profiles on a laser print actual size at the top', () => {
		const p = ippProfile({ host: 'hp.local', hints: {} }, 'HP', 'receipts');
		expect([p.scale, p.position]).toEqual(['shrink', 'top']);
		expect(thermalProfile('10.0.0.9')).toMatchObject({
			kind: 'thermal',
			port: 9100,
			dots: 576,
			cut: true,
		});
	});
});

describe('withThermalDefaults', () => {
	it('fills settings added later into a profile saved by an older version', () => {
		const old = {
			kind: 'thermal',
			host: '10.0.0.9',
			port: 9100,
			name: 'Till',
			paperMm: 58,
			dots: 384,
			copies: 2,
			darkness: 4,
			cut: false,
			feed: 3,
		};
		const p = withThermalDefaults(old as unknown as ThermalProfile);
		expect(p).toMatchObject({ name: 'Till', paperMm: 58, dots: 384, copies: 2, cut: false });
		expect(p).toMatchObject({
			scale: 'actual',
			align: 'center',
			trim: true,
			dither: false,
			drawer: false,
			fullCut: false,
		});
	});
});

describe('receiveRemoteJob', () => {
	const job = {
		id: 7,
		name: 'Bill 7',
		mime: 'application/pdf',
		size: 3,
		copies: null,
		queue: null,
		pages: null,
		from: 'pos',
	};
	const save = (q: Partial<AutoPrintSettings['queues']>, ask = false) =>
		storageSet('autoPrint', JSON.stringify({ ...settings(q), askBeforePrint: ask }));

	async function setup(printOk: boolean) {
		vi.resetModules();
		const mem = new Map<string, string>();
		vi.stubGlobal('localStorage', {
			getItem: (k: string) => mem.get(k) ?? null,
			setItem: (k: string, v: string) => mem.set(k, v),
		});
		vi.stubGlobal('window', { dispatchEvent: () => true });
		const finish = vi.fn(async () => true);
		const escpos = vi.fn(async () => {
			if (!printOk) throw new Error('printer off');
		});
		vi.doMock('./api', async (orig) => ({
			...(await orig<typeof import('./api')>()),
			api: {
				remoteJobTake: async () => new Uint8Array([1, 2, 3]),
				remoteJobFinish: finish,
				printEscpos: escpos,
			},
		}));
		vi.doMock('./printing', async (orig) => ({
			...(await orig<typeof import('./printing')>()),
			fromBytes: async () => ({}),
			compose: async () => ({ pdf: new Uint8Array(), pages: 1, sheets: 1 }),
			renderReceipt: async () => ({}),
		}));
		const mod = await import('./autoPrint');
		return { mod, finish, escpos };
	}

	it('waits under the bell until a default printer is chosen', async () => {
		const { mod, escpos } = await setup(true);
		save({});
		const r = await mod.receiveRemoteJob(job);
		expect(r).toMatchObject({ held: true, reason: 'noDefault' });
		expect(escpos).not.toHaveBeenCalled();
	});

	it('prints on the default printer without asking', async () => {
		const { mod, finish, escpos } = await setup(true);
		save({ receipts: thermalProfile('10.0.0.9') });
		const r = await mod.receiveRemoteJob(job);
		expect(r).toMatchObject({ held: false, entry: { ok: true } });
		expect(escpos).toHaveBeenCalledOnce();
		expect(finish).toHaveBeenCalledWith(7, expect.objectContaining({ ok: true }));
	});

	it("holds a job the default printer couldn't print, without failing it for the POS", async () => {
		const { mod, finish } = await setup(false);
		save({ receipts: thermalProfile('10.0.0.9') });
		const r = await mod.receiveRemoteJob(job);
		expect(r).toMatchObject({ held: true, reason: 'failed', message: 'printer off' });
		expect(finish).not.toHaveBeenCalled();
	});

	it('always asks when that is turned on', async () => {
		const { mod } = await setup(true);
		save({ receipts: thermalProfile('10.0.0.9') }, true);
		expect(await mod.receiveRemoteJob(job)).toMatchObject({ held: true, reason: 'ask' });
		vi.unstubAllGlobals();
	});
});
