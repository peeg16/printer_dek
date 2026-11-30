// One way to hand a composed PDF to a printer, shared by the Print screen and
// the print service: as DragonPrinter's own clear raster when the printer takes
// it (sharp black text; also the only way into printers without PDF support,
// like the HP LaserJet Pro M126nw), else as the PDF itself.
import { api, Device, JobOptions, PrintCaps } from './api';
import { Darkness, renderForPrint } from './printing';

export interface ClearSettings {
	/** Pure black and white at `darkness` (else plain grey raster when raster is needed). */
	clear: boolean;
	darkness: Darkness;
}

export type SendPhase = 'rendering' | 'sending';

/** How a job will go to this printer. */
export function route(caps: PrintCaps, clear: ClearSettings): 'raster' | 'pdf' | null {
	if (caps.rasterDpi && (clear.clear || !caps.pdf)) return 'raster';
	if (caps.pdf) return 'pdf';
	return null;
}

export class PrinterFormatError extends Error {
	code = 'print_format';
	params = {};
	constructor() {
		super('printer takes neither PDF nor grey raster');
	}
}

/** Send `pdf` (already laid out on the printer's paper). Returns the printer's job id. */
export async function sendToPrinter(
	device: Device,
	caps: PrintCaps,
	pdf: Uint8Array,
	options: JobOptions,
	clear: ClearSettings,
	onPhase?: (p: SendPhase) => void,
): Promise<number | null> {
	const how = route(caps, clear);
	if (how === null) throw new PrinterFormatError();
	if (how === 'pdf') {
		onPhase?.('sending');
		return api.print(device, caps.resource, pdf, options);
	}
	onPhase?.('rendering');
	const raster = await renderForPrint(pdf, {
		dpi: caps.rasterDpi!,
		clear: clear.clear,
		darkness: clear.darkness,
	});
	onPhase?.('sending');
	return api.printRaster(device, caps.resource, raster, {
		...options,
		// High unless the caller chose (e.g. draft for long runs).
		printQuality: options.printQuality ?? (caps.qualityHigh ? 5 : undefined),
		contentOptimize: caps.optimizeText && clear.clear ? 'text' : options.contentOptimize,
	});
}
