import { useEffect, useMemo, useState } from "react";
import {
  api,
  AppError,
  Density,
  Device,
  deviceKey,
  Discovered,
  Port,
  ServiceStatus,
  toAppError,
  VirtualStatus,
} from "../api";
import { Button, ErrorBanner, Field, Icon, PageHeader, SelectField, Switch } from "../components";
import { useLoad } from "../hooks";
import { useI18n } from "../i18n";
import { useSnackbar } from "../snackbar";
import { A4, Darkness, Orientation, papersFrom, ScaleMode } from "../printing";
import { Align } from "../raster";
import PrintPreview from "./PrintPreview";
import CloudCard from "./CloudCard";
import ReceiptFinder from "./ReceiptFinder";
import {
  AutoPrintSettings,
  dotsFor,
  IppProfile,
  ippProfile,
  JobLogEntry,
  loadAutoPrint,
  localThermalProfile,
  loadJobLog,
  newApiKey,
  PrinterProfile,
  printWithProfile,
  Quality,
  QueueId,
  QUEUES,
  sampleBill,
  sampleReceipt,
  saveAutoPrint,
  serviceConfig,
  SETTINGS_EVENT,
  ThermalProfile,
  thermalProfile,
} from "../autoPrint";

const DARKNESS: Darkness[] = [1, 2, 3, 4, 5];

/**
 * Automatic printing for other programs (web POS, billing, ERP): virtual
 * printers and an HTTP service bring documents in; each queue (documents,
 * receipts) prints on its own printer with driver-like settings.
 */
export default function AutoPrint({
  device,
  deviceName,
  ledm,
  status,
  onStatus,
  virtualStatus,
  onVirtualStatus,
  found,
  rawOnly = false,
  localPort = null,
}: {
  /** The open printer is connected to this computer (USB…), not the network. */
  localPort?: Port | null;
  device: Device;
  deviceName: string;
  /** The open printer only takes raw printing (port 9100): a receipt printer. */
  rawOnly?: boolean;
  /** The open printer speaks HP LEDM (toner darkness is adjustable). */
  ledm: boolean;
  status: ServiceStatus | null;
  onStatus: (s: ServiceStatus) => void;
  virtualStatus: VirtualStatus | null;
  onVirtualStatus: (s: VirtualStatus) => void;
  /** Devices found on the network (thermal printers among them). */
  found: Discovered[];
}) {
  const { t } = useI18n();
  const snack = useSnackbar();
  const [s, setS] = useState<AutoPrintSettings>(loadAutoPrint);
  const [error, setError] = useState<AppError | null>(null);
  const [busy, setBusy] = useState<null | "service" | "virtual" | "density">(null);
  // Start with the computer, so a POS can always reach DragonPrinter.
  const [autostart, setAutostart] = useState<boolean | null>(null);
  useEffect(() => {
    api.autostartGet().then(setAutostart, () => setAutostart(null));
  }, []);
  const changeAutostart = (on: boolean) =>
    api.autostartSet(on).then(setAutostart, (e) => setError(toAppError(e)));
  /** A POS connection was turned on: start with the computer from now on too. */
  const startWithComputer = () => {
    if (autostart === false) void changeAutostart(true);
  };
  const [log, setLog] = useState<JobLogEntry[]>(loadJobLog);
  const [showKey, setShowKey] = useState(false);
  const [portText, setPortText] = useState(String(s.port));

  const update = (patch: Partial<AutoPrintSettings>) =>
    setS((prev) => {
      const next = { ...prev, ...patch };
      saveAutoPrint(next);
      return next;
    });
  const setQueue = (q: QueueId, p: PrinterProfile | null) => update({ queues: { ...s.queues, [q]: p } });

  useEffect(() => {
    const refresh = () => setLog(loadJobLog());
    window.addEventListener("autoprint-log", refresh);
    // A default printer chosen on the POS jobs page.
    const reload = () => setS(loadAutoPrint());
    window.addEventListener(SETTINGS_EVENT, reload);
    return () => {
      window.removeEventListener("autoprint-log", refresh);
      window.removeEventListener(SETTINGS_EVENT, reload);
    };
  }, []);

  const density = useLoad<Density | null>(
    () => (ledm ? api.density(device).catch(() => null) : Promise.resolve(null)),
    [device.host, ledm],
  );

  async function applyService(next: AutoPrintSettings) {
    if (next.enabled) startWithComputer();
    setBusy("service");
    setError(null);
    try {
      onStatus(next.enabled ? await api.serviceStart(serviceConfig(next)) : await api.serviceStop());
    } catch (e) {
      setError(toAppError(e));
      onStatus(await api.serviceStatus());
    } finally {
      setBusy(null);
    }
  }
  const changeService = (patch: Partial<AutoPrintSettings>) => {
    const next = { ...s, ...patch };
    update(patch);
    if (next.enabled || patch.enabled === false) applyService(next);
  };

  async function toggleVirtual(on: boolean) {
    if (on) startWithComputer();
    update({ virtualEnabled: on });
    setBusy("virtual");
    setError(null);
    try {
      onVirtualStatus(on ? await api.virtualStart(s.virtualPort) : await api.virtualStop());
    } catch (e) {
      setError(toAppError(e));
      onVirtualStatus(await api.virtualStatus());
    } finally {
      setBusy(null);
    }
  }

  async function setDarkness(level: number) {
    setBusy("density");
    setError(null);
    try {
      await api.setDensity(device, level);
      density.reload();
      snack(t("auto.densitySaved", { n: level }), { kind: "success" });
    } catch (e) {
      setError(toAppError(e));
    } finally {
      setBusy(null);
    }
  }

  const lanHost = s.allowLan ? "<this-computer-ip>" : "127.0.0.1";
  const curl = `curl -X POST "http://${lanHost}:${s.port}/print?queue=receipts&name=Bill%201042" \\\n  -H "X-Api-Key: ${showKey ? s.apiKey : "<api-key>"}" \\\n  -H "Content-Type: application/pdf" \\\n  --data-binary @bill.pdf`;
  const lanUrls = (virtualStatus?.urls ?? []).filter((u) => !u.includes("//localhost"));

  return (
    <section className="page">
      <PageHeader title={t("auto.title")} subtitle={t("auto.subtitle")} />
      <ErrorBanner error={error} />

      {/* ---- printers for each queue */}
      {QUEUES.map((q) => (
        <QueueCard
          key={q}
          queue={q}
          profile={s.queues[q]}
          onChange={(p) => setQueue(q, p)}
          device={device}
          deviceName={deviceName}
          found={found}
          onError={setError}
          rawOnly={rawOnly}
          localPort={localPort}
        />
      ))}

      {/* ---- ask first: POS jobs wait under the bell for Print / Cancel */}
      <label className={s.askBeforePrint ? "toggle-card" : "toggle-card off"}>
        <span className="switch-text">
          <span className="title-m">{t("pos.ask")}</span>
          <small>{s.askBeforePrint ? t("pos.askOn") : t("pos.askOff")}</small>
        </span>
        <input
          type="checkbox"
          role="switch"
          className="switch"
          checked={s.askBeforePrint}
          onChange={(e) => update({ askBeforePrint: e.target.checked })}
        />
      </label>

      {/* ---- a POS on another network: through the cloud relay */}
      <CloudCard />

      {/* ---- always running: a POS (or its dragonprinter:// link) finds it */}
      {autostart !== null && (
        <label className={autostart ? "toggle-card" : "toggle-card off"}>
          <span className="switch-text">
            <span className="title-m">{t("auto.autostart")}</span>
            <small>{autostart ? t("auto.autostartOn") : t("auto.autostartOff")}</small>
          </span>
          <input
            type="checkbox"
            role="switch"
            className="switch"
            checked={autostart}
            onChange={(e) => void changeAutostart(e.target.checked)}
          />
        </label>
      )}

      {/* ---- way in 1: virtual printers (web POS, any app that prints) */}
      <label className={virtualStatus?.running ? "toggle-card" : "toggle-card off"}>
        <span className="switch-text">
          <span className="title-m">{t("auto.virtual")}</span>
          <small>{virtualStatus?.running ? t("auto.virtualOn") : t("auto.virtualOff")}</small>
        </span>
        <input
          type="checkbox"
          role="switch"
          className="switch"
          checked={s.virtualEnabled && !!virtualStatus?.running}
          disabled={busy === "virtual"}
          onChange={(e) => toggleVirtual(e.target.checked)}
        />
      </label>
      {virtualStatus?.running && (
        <div className="card form-card">
          <section className="form-section">
            <h2 className="form-legend">{t("auto.addPrinter")}</h2>
            <p className="muted">{virtualStatus.advertised ? t("auto.advertised") : t("auto.notAdvertised")}</p>
            {/* Windows silently blocks other devices if the first-run firewall prompt was dismissed. */}
            {/Windows/.test(navigator.userAgent) && <p className="muted">{t("auto.windowsFirewall")}</p>}
            <ul className="url-list">
              {lanUrls.map((u) => (
                <li key={u}>
                  <code>{u}</code>
                  <span className="muted"> · {u.endsWith("/receipt") ? t("auto.receiptsQueue") : t("auto.documentsQueue")}</span>
                </li>
              ))}
            </ul>
            <ol className="steps">
              <li>
                <b>Windows:</b> {t("auto.setupWindows")}
              </li>
              <li>
                <b>Mac:</b> {t("auto.setupMac")}
              </li>
              <li>
                <b>Android:</b> {t("auto.setupAndroid")}
              </li>
              <li>
                <b>{t("auto.webPos")}:</b> {t("auto.setupWebPos")}
              </li>
            </ol>
          </section>
        </div>
      )}

      {/* ---- way in 2: HTTP print service (systems that can call a URL) */}
      <label className={status?.running ? "toggle-card" : "toggle-card off"}>
        <span className="switch-text">
          <span className="title-m">{t("auto.service")}</span>
          <small>
            {status?.running ? t("auto.running", { address: status.address ?? "" }) : t("auto.stopped")}
          </small>
        </span>
        <input
          type="checkbox"
          role="switch"
          className="switch"
          checked={s.enabled && !!status?.running}
          disabled={busy === "service"}
          onChange={(e) => changeService({ enabled: e.target.checked })}
        />
      </label>
      {s.enabled && (
        <div className="card form-card">
          <section className="form-section">
            <h2 className="form-legend">{t("auto.connect")}</h2>
            <p className="muted">{t("auto.connectHint")}</p>
            <div className="grid-2">
              <Field label={t("auto.port")} hint={t("auto.portHint")}>
                <input
                  inputMode="numeric"
                  value={portText}
                  onChange={(e) => setPortText(e.target.value.replace(/\D/g, ""))}
                  onBlur={() => {
                    const p = Number(portText);
                    if (p >= 1024 && p <= 65535 && p !== s.port) changeService({ port: p });
                    else setPortText(String(s.port));
                  }}
                />
              </Field>
              <Field label={t("auto.apiKey")} hint={t("auto.apiKeyHint")}>
                <input readOnly spellCheck={false} value={showKey ? s.apiKey : "•".repeat(24)} />
              </Field>
            </div>
            <div className="row wrap">
              <Button variant="text" icon={showKey ? "visibility_off" : "visibility"} onClick={() => setShowKey((v) => !v)}>
                {showKey ? t("auto.hideKey") : t("auto.showKey")}
              </Button>
              <Button
                variant="text"
                icon="content_copy"
                onClick={() => navigator.clipboard.writeText(s.apiKey).then(() => snack(t("auto.copied"), { kind: "success" }))}
              >
                {t("auto.copyKey")}
              </Button>
              <Button variant="text" icon="autorenew" onClick={() => changeService({ apiKey: newApiKey() })}>
                {t("auto.newKey")}
              </Button>
            </div>
            <div className="switch-group">
              <Switch label={t("auto.allowLan")} hint={t("auto.allowLanHint")} checked={s.allowLan} onChange={(v) => changeService({ allowLan: v })} />
            </div>
            <pre className="code-block">{curl}</pre>
            <p className="muted">{t("auto.jsonHint")}</p>
          </section>
        </div>
      )}

      {/* ---- toner darkness of the open printer (HP) */}
      {ledm && density.data && density.data.levels.length > 0 && (
        <div className="card form-card">
          <section className="form-section">
            <h2 className="form-legend">{t("auto.density")}</h2>
            <p className="muted">{t("auto.densityHint", { name: deviceName })}</p>
            <div className="row wrap">
              {density.data.levels.map((n) => (
                <Button
                  key={n}
                  variant={density.data?.level === n ? "filled" : "outlined"}
                  disabled={!!busy}
                  busy={busy === "density" && density.data?.level !== n}
                  onClick={() => density.data?.level !== n && setDarkness(n)}
                >
                  {n === 3 ? t("auto.densityDefault", { n }) : String(n)}
                </Button>
              ))}
            </div>
          </section>
        </div>
      )}

      {/* ---- web POS sites allowed to print without the API key */}
      <div className="card form-card">
        <section className="form-section">
          <h2 className="form-legend">{t("site.listTitle")}</h2>
          {s.allowedSites.length === 0 ? (
            <p className="muted">{t("site.listEmpty")}</p>
          ) : (
            <ul className="list plain job-log">
              {s.allowedSites.map((site) => (
                <li key={site}>
                  <Icon name="verified_user" className="ok" />
                  <span className="grow">
                    <span className="headline">{site.replace(/^https?:\/\//, "")}</span>
                  </span>
                  <Button variant="text" icon="close" onClick={() => update({ allowedSites: s.allowedSites.filter((x) => x !== site) })}>
                    {t("site.remove")}
                  </Button>
                </li>
              ))}
            </ul>
          )}
        </section>
      </div>

      {/* ---- what arrived */}
      <div className="card form-card">
        <section className="form-section">
          <h2 className="form-legend">{t("auto.recent")}</h2>
          {log.length === 0 ? (
            <p className="muted">{t("auto.noJobs")}</p>
          ) : (
            <ul className="list plain job-log">
              {log.map((j, i) => (
                <li key={`${j.at}-${i}`}>
                  <Icon name={j.ok ? "check_circle" : "error"} className={j.ok ? "ok" : "bad"} />
                  <span className="grow">
                    <span className="headline">{j.name}</span>
                    <small>
                      {new Date(j.at).toLocaleString()} · {j.from}
                      {j.queue ? ` · ${t(j.queue === "receipts" ? "auto.receiptsQueue" : "auto.documentsQueue")}` : ""}
                      {j.ok ? ` · ${t("auto.jobPages", { n: j.pages ?? 0 })}` : ` · ${j.message}`}
                    </small>
                  </span>
                </li>
              ))}
            </ul>
          )}
        </section>
      </div>
    </section>
  );
}

// ------------------------------------------------------------------ one queue

function QueueCard({
  queue,
  profile,
  onChange,
  device,
  deviceName,
  found,
  onError,
  rawOnly,
  localPort,
}: {
  localPort: Port | null;
  queue: QueueId;
  profile: PrinterProfile | null;
  onChange: (p: PrinterProfile | null) => void;
  device: Device;
  deviceName: string;
  found: Discovered[];
  onError: (e: AppError | null) => void;
  rawOnly: boolean;
}) {
  const { t } = useI18n();
  const snack = useSnackbar();
  const [testing, setTesting] = useState(false);
  // A receipt printer (raw port 9100 only) is used as a thermal printer.
  const isThis = localPort
    ? profile?.kind === "thermal" && JSON.stringify(profile.link) === JSON.stringify(localPort.link)
    : rawOnly
      ? profile?.kind === "thermal" && profile.host === device.host
      : profile?.kind === "ipp" && deviceKey(profile.device) === deviceKey(device);
  const useThis = () =>
    onChange(
      localPort
        ? localThermalProfile(localPort)
        : rawOnly
          ? thermalProfile(device.host, 9100, deviceName)
          : ippProfile(device, deviceName, queue),
    );
  const thermals = (found ?? []).filter((d) => d.rawOnly);

  async function test() {
    if (!profile) return;
    setTesting(true);
    onError(null);
    try {
      const doc = queue === "receipts" ? await sampleReceipt() : await sampleBill();
      const r = await printWithProfile(profile, t(queue === "receipts" ? "auto.testReceiptName" : "auto.testName"), doc, { copies: 1 });
      snack(r.jobId ? t("print.sentJob", { id: r.jobId }) : t("print.sent"), { kind: "success" });
    } catch (e) {
      onError(toAppError(e));
    } finally {
      setTesting(false);
    }
  }

  return (
    <div className="card form-card">
      <section className="form-section">
        <h2 className="form-legend">
          <Icon name={queue === "receipts" ? "receipt_long" : "description"} /> {t(queue === "receipts" ? "auto.receipts" : "auto.documents")}
        </h2>
        <p className="muted">{t(queue === "receipts" ? "auto.receiptsHint" : "auto.documentsHint")}</p>
        <p className="auto-target">
          <Icon name={profile?.kind === "thermal" ? "receipt" : "print"} />
          <span className="grow">
            {profile ? profile.name : t("auto.noPrinter")}
            {profile?.kind === "thermal" && <small> · {t("auto.thermal")}</small>}
            {isThis && <small> · {t("auto.thisPrinter")}</small>}
          </span>
          {profile && (
            <Button variant="text" icon="close" onClick={() => onChange(null)}>
              {t("auto.remove")}
            </Button>
          )}
        </p>
        <div className="row wrap">
          {!isThis && (
            <Button variant="tonal" icon={rawOnly ? "receipt" : "print"} onClick={useThis}>
              {t("auto.useThis", { name: deviceName })}
            </Button>
          )}
          {queue === "receipts" &&
            thermals
              .filter((d) => !(profile?.kind === "thermal" && profile.host === d.host))
              .map((d) => (
                <Button key={d.host} variant="tonal" icon="receipt" onClick={() => onChange(thermalProfile(d.host, 9100))}>
                  {t("auto.useThermal", { host: d.addresses[0] ?? d.host })}
                </Button>
              ))}
        </div>
        {queue === "receipts" && profile?.kind !== "thermal" && (
          <ReceiptFinder onUse={(host, port) => onChange(thermalProfile(host, port))} />
        )}
      </section>

      {profile?.kind === "ipp" && <IppSettings profile={profile} onChange={onChange} />}
      {profile?.kind === "thermal" && <ThermalSettings profile={profile} onChange={onChange} />}
      {profile && <PrintPreview profile={profile} />}

      {profile && (
        <section className="form-section">
          <div className="row wrap">
            <Button variant="tonal" icon={queue === "receipts" ? "receipt_long" : "description"} busy={testing} disabled={testing} onClick={test}>
              {t(queue === "receipts" ? "auto.testReceipt" : "auto.test")}
            </Button>
            <small className="muted">{t("auto.testHint")}</small>
          </div>
        </section>
      )}
    </div>
  );
}

/** Driver-like settings for an IPP printer, limited to what it supports. */
function IppSettings({ profile: p, onChange }: { profile: IppProfile; onChange: (p: PrinterProfile) => void }) {
  const { t } = useI18n();
  const set = (patch: Partial<IppProfile>) => onChange({ ...p, ...patch });
  const caps = useLoad(() => api.printCaps(p.device), [deviceKey(p.device)]);
  const c = caps.data;
  const papers = useMemo(() => {
    const list = c ? papersFrom(c.media) : [];
    return list.length ? list : [A4];
  }, [c]);
  const paper = papers.find((x) => x.media === p.media) ?? papers.find((x) => x.media === c?.mediaDefault) ?? papers[0];
  const sides = [{ value: "one-sided", label: t("print.oneSided") }];
  if (c?.sides.includes("two-sided-long-edge")) sides.push({ value: "two-sided-long-edge", label: t("print.longEdge") });
  if (c?.sides.includes("two-sided-short-edge")) sides.push({ value: "two-sided-short-edge", label: t("print.shortEdge") });
  const colorModes: { value: IppProfile["colorMode"]; label: string }[] = [{ value: "auto", label: t("auto.colorAuto") }];
  if (c?.colorModes.includes("monochrome")) colorModes.push({ value: "monochrome", label: t("print.colorMono") });
  if (c?.color) colorModes.push({ value: "color", label: t("print.colorColor") });

  return (
    <section className="form-section">
      <h3 className="form-subtitle">{t("auto.driverSettings")}</h3>
      <div className="grid-2">
        <Field label={t("print.copies")}>
          <input
            type="number"
            min={1}
            max={99}
            value={p.copies}
            onChange={(e) => set({ copies: Math.max(1, Math.min(99, Math.floor(Number(e.target.value)) || 1)) })}
          />
        </Field>
        <SelectField<string>
          label={t("print.paper")}
          value={paper.media}
          onChange={(v) => set({ media: v })}
          options={papers.map((x) => ({ value: x.media, label: x.label }))}
        />
        <SelectField<Orientation>
          label={t("print.orientation")}
          value={p.orientation}
          onChange={(v) => set({ orientation: v })}
          options={[
            { value: "auto", label: t("print.orientAuto") },
            { value: "portrait", label: t("print.orientPortrait") },
            { value: "landscape", label: t("print.orientLandscape") },
          ]}
        />
        <SelectField<Quality>
          label={t("auto.quality")}
          value={p.quality}
          onChange={(v) => set({ quality: v })}
          options={[
            { value: "draft", label: t("auto.qualityDraft") },
            { value: "normal", label: t("auto.qualityNormal") },
            { value: "high", label: t("auto.qualityHigh") },
          ]}
        />
        <SelectField<ScaleMode>
          label={t("auto.scale")}
          value={p.scale}
          onChange={(v) => set({ scale: v })}
          options={[
            { value: "fit", label: t("auto.scaleFit") },
            { value: "shrink", label: t("auto.scaleShrink") },
            { value: "actual", label: t("auto.scaleActual") },
          ]}
        />
        <SelectField<"center" | "top">
          label={t("auto.position")}
          value={p.position}
          onChange={(v) => set({ position: v })}
          options={[
            { value: "center", label: t("auto.positionCenter") },
            { value: "top", label: t("auto.positionTop") },
          ]}
        />
        {sides.length > 1 && (
          <SelectField<string> label={t("print.sides")} value={p.sides} onChange={(v) => set({ sides: v })} options={sides} />
        )}
        {colorModes.length > 1 && (
          <SelectField<IppProfile["colorMode"]> label={t("print.color")} value={p.colorMode} onChange={(v) => set({ colorMode: v })} options={colorModes} />
        )}
        {p.clear && (
          <SelectField<Darkness>
            label={t("print.darkness")}
            value={p.darkness}
            onChange={(v) => set({ darkness: v })}
            hint={t("print.darknessHint")}
            options={DARKNESS.map((n) => ({ value: n, label: t(`print.darkness${n}`) }))}
          />
        )}
      </div>
      <div className="switch-group">
        <Switch
          label={t("print.clear")}
          hint={c && !c.rasterDpi ? t("auto.clearUnavailable") : t("print.clearHint")}
          checked={p.clear}
          onChange={(v) => set({ clear: v })}
        />
      </div>
    </section>
  );
}

/** Settings for a thermal receipt printer, grouped like a POS printer driver. */
/** Common receipt roll widths, in mm. */
const ROLLS = [58, 76, 80, 104, 112];
/** Text sizes offered for "actual size" receipts, in percent. */
const ZOOMS = [70, 80, 90, 100, 110, 125, 150, 175, 200];

function ThermalSettings({ profile: p, onChange }: { profile: ThermalProfile; onChange: (p: PrinterProfile) => void }) {
  const { t } = useI18n();
  const set = (patch: Partial<ThermalProfile>) => onChange({ ...p, ...patch });
  const num = (v: string, min: number, max: number, fallback: number) => Math.max(min, Math.min(max, Math.floor(Number(v)) || fallback));
  return (
    <>
      <section className="form-section">
        <h3 className="form-subtitle">{t("auto.groupPaper")}</h3>
        <div className="grid-2">
          <SelectField<number>
            label={t("auto.paperWidth")}
            value={ROLLS.includes(p.paperMm) ? p.paperMm : 0}
            onChange={(v) => (v ? set({ paperMm: v, dots: dotsFor(v) }) : set({ paperMm: 70, dots: dotsFor(70) }))}
            options={[
              ...ROLLS.map((mm) => ({ value: mm, label: `${mm} mm` })),
              { value: 0, label: t("auto.paperOther") },
            ]}
          />
          {!ROLLS.includes(p.paperMm) && (
            <Field label={t("auto.paperCustom")} hint={t("auto.paperCustomHint")}>
              <input
                type="number"
                min={30}
                max={130}
                value={p.paperMm}
                onChange={(e) => {
                  const mm = num(e.target.value, 30, 130, 70);
                  set({ paperMm: mm, dots: dotsFor(mm) });
                }}
              />
            </Field>
          )}
          <Field label={t("auto.dots")} hint={t("auto.dotsHint")}>
            <input
              inputMode="numeric"
              value={p.dots}
              onChange={(e) => set({ dots: Math.max(128, Math.min(1024, Number(e.target.value.replace(/\D/g, "")) || dotsFor(p.paperMm))) })}
            />
          </Field>
          <Field label={t(p.link ? "auto.connection" : "auto.thermalHost")}>
            <input value={p.link ? `${p.name} (${t(`devices.local_${p.link.type}`)})` : `${p.host}:${p.port}`} readOnly />
          </Field>
        </div>
      </section>

      <section className="form-section">
        <h3 className="form-subtitle">{t("auto.groupLayout")}</h3>
        <div className="grid-2">
          <SelectField<ThermalProfile["scale"]>
            label={t("auto.receiptScale")}
            value={p.scale}
            onChange={(v) => set({ scale: v })}
            options={[
              { value: "actual", label: t("auto.receiptScaleActual") },
              { value: "fit", label: t("auto.receiptScaleFit") },
            ]}
          />
          <SelectField<Align>
            label={t("auto.align")}
            value={p.align}
            onChange={(v) => set({ align: v })}
            options={[
              { value: "left", label: t("auto.alignLeft") },
              { value: "center", label: t("auto.alignCenter") },
              { value: "right", label: t("auto.alignRight") },
            ]}
          />
          <Field label={t("auto.marginMm")} hint={t("auto.marginHint")}>
            <input type="number" min={0} max={15} value={p.marginMm} onChange={(e) => set({ marginMm: num(e.target.value, 0, 15, 0) })} />
          </Field>
          <Field label={t("auto.topMm")}>
            <input type="number" min={0} max={30} value={p.topMm} onChange={(e) => set({ topMm: num(e.target.value, 0, 30, 0) })} />
          </Field>
          {p.scale === "actual" && (
            <SelectField<number>
              label={t("auto.zoom")}
              hint={t("auto.zoomHint")}
              value={ZOOMS.includes(p.zoom ?? 100) ? (p.zoom ?? 100) : 100}
              onChange={(v) => set({ zoom: v })}
              options={ZOOMS.map((z) => ({ value: z, label: z === 100 ? t("auto.zoomNormal") : `${z} %` }))}
            />
          )}
          <SelectField<ThermalProfile["lengthMode"]>
            label={t("auto.length")}
            hint={t("auto.lengthHint")}
            value={p.lengthMode ?? "auto"}
            onChange={(v) => set({ lengthMode: v })}
            options={[
              { value: "auto", label: t("auto.lengthAuto") },
              { value: "fixed", label: t("auto.lengthFixed") },
              { value: "max", label: t("auto.lengthMax") },
            ]}
          />
          {(p.lengthMode ?? "auto") !== "auto" && (
            <Field label={t("auto.lengthMm")}>
              <input type="number" min={20} max={1000} value={p.lengthMm ?? 100} onChange={(e) => set({ lengthMm: num(e.target.value, 20, 1000, 100) })} />
            </Field>
          )}
        </div>
        <div className="switch-group">
          <Switch label={t("auto.trim")} hint={t("auto.trimHint")} checked={p.trim} onChange={(v) => set({ trim: v })} />
        </div>
      </section>

      <section className="form-section">
        <h3 className="form-subtitle">{t("auto.groupQuality")}</h3>
        <div className="grid-2">
          <SelectField<Darkness>
            label={t("print.darkness")}
            value={p.darkness}
            onChange={(v) => set({ darkness: v })}
            hint={t("print.darknessHint")}
            options={DARKNESS.map((n) => ({ value: n, label: t(`print.darkness${n}`) }))}
          />
          <Field label={t("print.copies")}>
            <input type="number" min={1} max={20} value={p.copies} onChange={(e) => set({ copies: num(e.target.value, 1, 20, 1) })} />
          </Field>
        </div>
        <div className="switch-group">
          <Switch label={t("auto.dither")} hint={t("auto.ditherHint")} checked={p.dither} onChange={(v) => set({ dither: v })} />
        </div>
      </section>

      <section className="form-section">
        <h3 className="form-subtitle">{t("auto.groupFinish")}</h3>
        <div className="grid-2">
          <Field label={t("auto.feed")} hint={t("auto.feedHint")}>
            <input type="number" min={0} max={20} value={p.feed} onChange={(e) => set({ feed: num(e.target.value, 0, 20, 0) })} />
          </Field>
          {p.cut && (
            <SelectField<"partial" | "full">
              label={t("auto.cutMode")}
              value={p.fullCut ? "full" : "partial"}
              onChange={(v) => set({ fullCut: v === "full" })}
              options={[
                { value: "partial", label: t("auto.cutPartial") },
                { value: "full", label: t("auto.cutFull") },
              ]}
            />
          )}
        </div>
        <div className="switch-group">
          <Switch label={t("auto.cut")} hint={t("auto.cutHint")} checked={p.cut} onChange={(v) => set({ cut: v })} />
          <Switch label={t("auto.drawer")} hint={t("auto.drawerHint")} checked={p.drawer} onChange={(v) => set({ drawer: v })} />
        </div>
      </section>
    </>
  );
}
