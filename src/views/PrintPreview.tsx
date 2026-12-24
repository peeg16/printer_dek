import { useEffect, useRef, useState } from "react";
import { api, deviceKey } from "../api";
import { Button, Icon } from "../components";
import { useI18n } from "../i18n";
import { renderForPrint, RasterJob, THERMAL_DPI } from "../printing";
import { bitsToRgba } from "../raster";
import { documentLayout, IppProfile, PrinterProfile, receiptRaster, sampleBill, sampleReceipt, ThermalProfile } from "../autoPrint";
import { ACCEPT } from "../files";

/** Pixels per inch of the document preview: enough to read, quick to draw. */
const DOC_PREVIEW_DPI = 72;
/** Pages shown in the document preview. */
const DOC_PREVIEW_PAGES = "1-2";

type Source = { kind: "sample" } | { kind: "file"; name: string; bytes: Uint8Array };

/**
 * What a queue's printer will put on paper with the current settings: the
 * same code path as the real print, drawn on screen. Redrawn when a setting
 * changes; a sample bill or the user's own file.
 */
export default function PrintPreview({ profile }: { profile: PrinterProfile }) {
  const { t } = useI18n();
  const [source, setSource] = useState<Source>({ kind: "sample" });
  const [pages, setPages] = useState<{ raster: RasterJob; label: string } | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const fileInput = useRef<HTMLInputElement>(null);

  // Every setting that changes the printed result (not copies, cut, drawer…).
  const key =
    profile.kind === "thermal"
      ? JSON.stringify([profile.dots, profile.paperMm, profile.darkness, profile.scale, profile.align, profile.marginMm, profile.topMm, profile.trim, profile.dither, profile.zoom, profile.lengthMode, profile.lengthMm])
      : JSON.stringify([deviceKey(profile.device), profile.media, profile.orientation, profile.scale, profile.position, profile.clear, profile.darkness]);
  const sourceKey = source.kind === "sample" ? "sample" : `${source.name}:${source.bytes.length}`;

  useEffect(() => {
    let cancelled = false;
    const timer = window.setTimeout(async () => {
      setBusy(true);
      setError(null);
      try {
        const next = profile.kind === "thermal" ? await receiptPreview(profile, source, t) : await documentPreview(profile, source, t);
        if (!cancelled) setPages(next);
      } catch (e) {
        if (!cancelled) setError(e instanceof Error ? e.message : String((e as { message?: string })?.message ?? e));
      } finally {
        if (!cancelled) setBusy(false);
      }
    }, 250);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [key, sourceKey]);

  const thermal = profile.kind === "thermal";

  return (
    <section className="form-section">
      <h3 className="form-subtitle">{t("auto.preview")}</h3>
      <p className="muted">{t("auto.previewHint")}</p>
      <div className="row wrap">
        <Button variant={source.kind === "sample" ? "tonal" : "text"} icon={thermal ? "receipt_long" : "description"} onClick={() => setSource({ kind: "sample" })}>
          {t("auto.previewSample")}
        </Button>
        <Button variant={source.kind === "file" ? "tonal" : "text"} icon="upload_file" onClick={() => fileInput.current?.click()}>
          {source.kind === "file" ? source.name : t("auto.previewFile")}
        </Button>
        <input
          ref={fileInput}
          type="file"
          accept={ACCEPT}
          hidden
          onChange={async (e) => {
            const f = e.target.files?.[0];
            e.target.value = "";
            if (f) setSource({ kind: "file", name: f.name, bytes: new Uint8Array(await f.arrayBuffer()) });
          }}
        />
      </div>

      <div className={thermal ? "preview-stage roll" : "preview-stage sheets"} aria-busy={busy}>
        {error ? (
          <p className="preview-note error-text">
            <Icon name="error" /> {t("auto.previewFailed", { detail: error })}
          </p>
        ) : pages ? (
          <PreviewCanvas raster={pages.raster} thermal={thermal} paperMm={thermal ? (profile as ThermalProfile).paperMm : 0} />
        ) : (
          <p className="preview-note">{t("auto.previewWorking")}</p>
        )}
        {busy && pages && <span className="preview-busy">{t("auto.previewWorking")}</span>}
      </div>
      {pages && !error && <p className="muted preview-caption">{pages.label}</p>}
    </section>
  );
}

type T = ReturnType<typeof useI18n>["t"];

async function receiptPreview(p: ThermalProfile, source: Source, t: T) {
  const bytes = source.kind === "sample" ? await sampleReceipt() : source.bytes;
  const { raster } = await receiptRaster(p, source.kind === "sample" ? "sample.pdf" : source.name, bytes);
  const [w, h] = raster.sizes[0];
  const mm = (dots: number) => Math.round((dots / THERMAL_DPI) * 25.4);
  return { raster, label: t("auto.previewSize", { width: p.paperMm || mm(w), length: mm(h) }) };
}

async function documentPreview(p: IppProfile, source: Source, t: T) {
  const bytes = source.kind === "sample" ? await sampleBill() : source.bytes;
  const caps = await api.printCaps(p.device);
  const { composed, paper } = await documentLayout(p, caps, source.kind === "sample" ? "sample.pdf" : source.name, bytes, DOC_PREVIEW_PAGES);
  const raster = await renderForPrint(composed.pdf, { dpi: DOC_PREVIEW_DPI, clear: p.clear, darkness: p.darkness });
  return { raster, label: t("auto.previewPages", { n: composed.sheets, paper: paper.label }) };
}

/** Draws raster pages (1-bit or grey) on canvases at their real proportions. */
function PreviewCanvas({ raster, thermal, paperMm }: { raster: RasterJob; thermal: boolean; paperMm: number }) {
  const refs = useRef<(HTMLCanvasElement | null)[]>([]);
  useEffect(() => {
    let offset = 0;
    raster.sizes.forEach(([w, h], i) => {
      const c = refs.current[i];
      const bytes = raster.depth === "bits" ? Math.ceil(w / 8) * h : w * h;
      const part = raster.data.subarray(offset, offset + bytes);
      offset += bytes;
      if (!c) return;
      c.width = w;
      c.height = h;
      const rgba: Uint8ClampedArray<ArrayBuffer> =
        raster.depth === "bits"
          ? bitsToRgba(part, w, h)
          : (() => {
              const out = new Uint8ClampedArray(w * h * 4);
              for (let j = 0; j < w * h; j++) {
                out[j * 4] = out[j * 4 + 1] = out[j * 4 + 2] = part[j];
                out[j * 4 + 3] = 255;
              }
              return out;
            })();
      c.getContext("2d")!.putImageData(new ImageData(rgba, w, h), 0, 0);
    });
  }, [raster]);

  return (
    <>
      {raster.sizes.map(([w], i) => (
        <canvas
          key={i}
          ref={(el) => {
            refs.current[i] = el;
          }}
          className={thermal ? "preview-roll" : "preview-sheet"}
          // Receipts: on-screen width follows the roll (80 mm wider than 58 mm).
          style={thermal ? { width: `${Math.round((paperMm || (w / THERMAL_DPI) * 25.4) * 3.4)}px` } : undefined}
        />
      ))}
    </>
  );
}
