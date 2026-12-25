// Cloud connection: bills from a POS on another network.
//
// The POS sends bills to the relay (the Vercel site, /api/print) with this
// location's POS key. Here DragonPrinter collects them every few seconds with
// the location's connection key, prints each one through the same path as the
// local print service (default printer; the bell when a printer must be
// chosen), and reports how it went (/api/done). Only outgoing HTTPS: no
// router, firewall or VPN setup at the shop.
import { api, toAppError } from './api';
import { CloudSettings, loadAutoPrint, SETTINGS_EVENT } from './autoPrint';

const POLL_MS = 4000;
/** Wait longer between tries while the server can't be reached. */
const RETRY_MS = 15000;

export type CloudState = 'off' | 'connecting' | 'connected' | 'error';

export interface CloudStatus {
	state: CloudState;
	/** The location name the server knows this connection by. */
	location: string | null;
	/** Last successful check, ms since epoch. */
	lastCheck: number | null;
	/** Bills printed through the cloud since the app started. */
	printed: number;
	message: string | null;
}

interface RelayJob {
	id: string;
	name: string;
	copies: number | null;
	pages: string | null;
	queue: string | null;
	from: string;
	document: string;
	/** For HTML: the site its images and styles come from. */
	base?: string | null;
}

export const CLOUD_EVENT = 'cloud-status';

let status: CloudStatus = { state: 'off', location: null, lastCheck: null, printed: 0, message: null };
export const cloudStatus = () => status;

function setStatus(patch: Partial<CloudStatus>) {
	status = { ...status, ...patch };
	window.dispatchEvent(new CustomEvent(CLOUD_EVENT));
}

const base = (server: string) => server.trim().replace(/\/+$/, '');

async function relay<T>(c: CloudSettings, path: string, init: RequestInit = {}): Promise<T> {
	const r = await fetch(`${base(c.server)}${path}`, {
		...init,
		headers: { 'X-Agent-Key': c.key.trim(), 'Content-Type': 'application/json', ...init.headers },
		cache: 'no-store',
	});
	const body = await r.json().catch(() => ({}));
	if (!r.ok || body.ok === false) {
		const msg = body.message || body.error || `The server answered ${r.status}.`;
		throw Object.assign(new Error(msg), { status: r.status });
	}
	return body as T;
}

/** Check a server address and key once (the "Connect" button). Returns the location name. */
export async function testCloud(c: CloudSettings): Promise<string> {
	// peek: checks the key only; waiting bills stay for the loop to collect.
	const r = await relay<{ location: { name: string } }>(c, '/api/pull?peek=1');
	return r.location.name;
}

// ---- the loop

const inFlight = new Set<string>();
let timer: number | undefined;
let generation = 0;

async function handle(c: CloudSettings, job: RelayJob) {
	inFlight.add(job.id);
	try {
		const outcome = await api.cloudSubmit({
			document: job.document,
			name: job.name,
			copies: job.copies,
			pages: job.pages,
			queue: job.queue,
			from: `cloud · ${job.from}`,
			base: job.base ?? null,
		});
		await relay(c, '/api/done', {
			method: 'POST',
			body: JSON.stringify({ id: job.id, ok: outcome.ok, pages: outcome.pages, message: outcome.message }),
		}).catch(() => {});
		if (outcome.ok) setStatus({ printed: status.printed + 1 });
	} catch (e) {
		await relay(c, '/api/done', {
			method: 'POST',
			body: JSON.stringify({ id: job.id, ok: false, message: toAppError(e).message }),
		}).catch(() => {});
	} finally {
		inFlight.delete(job.id);
	}
}

async function tick(gen: number) {
	const c = loadAutoPrint().cloud;
	if (gen !== generation || !c.enabled || !c.key.trim()) return;
	let wait = POLL_MS;
	try {
		const r = await relay<{ location: { name: string }; jobs: RelayJob[] }>(c, '/api/pull');
		if (gen !== generation) return;
		setStatus({ state: 'connected', location: r.location.name, lastCheck: Date.now(), message: null });
		// Each bill on its own: one waiting under the bell doesn't hold up the others.
		for (const job of r.jobs) if (!inFlight.has(job.id)) void handle(c, job);
	} catch (e) {
		if (gen !== generation) return;
		const err = e as Error & { status?: number };
		setStatus({ state: 'error', message: err.message || String(e) });
		wait = RETRY_MS;
	}
	if (gen === generation) timer = window.setTimeout(() => tick(gen), wait);
}

/** Start, restart or stop the loop to match the saved settings. */
export function syncCloud() {
	generation += 1;
	window.clearTimeout(timer);
	const c = loadAutoPrint().cloud;
	if (!c.enabled || !c.key.trim()) {
		setStatus({ state: 'off', location: null, message: null });
		return;
	}
	setStatus({ state: 'connecting', message: null });
	void tick(generation);
}

/** Called once by the app: follows setting changes from any screen. */
export function startCloud() {
	syncCloud();
	window.addEventListener(SETTINGS_EVENT, syncCloud);
	return () => {
		window.removeEventListener(SETTINGS_EVENT, syncCloud);
		generation += 1;
		window.clearTimeout(timer);
	};
}
