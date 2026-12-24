import { useEffect, useMemo, useState } from "react";
import { deviceKey, Discovered, Port } from "../api";
import { Button, Dialog, Icon, LinearProgress, Switch } from "../components";
import { T, useI18n } from "../i18n";
import { useSnackbar } from "../snackbar";
import { formatMs, ReachMap, reachState } from "../reach";
import {
  AutoPrintSettings,
  failRemoteJob,
  ippProfile,
  localThermalProfile,
  loadAutoPrint,
  PrinterProfile,
  printRemoteJob,
  QUEUES,
  QueueId,
  setDefaultPrinter,
  SETTINGS_EVENT,
  thermalProfile,
  WaitingJob,
} from "../autoPrint";

/** One printer a held job can go to. */
interface Choice {
  key: string;
  label: string;
  profile: PrinterProfile;
  /** The network entry it came from (address, reach), when it was found. */
  found?: Discovered;
}

const profileKey = (p: PrinterProfile) =>
  p.kind === "thermal"
    ? p.link
      ? `local:${JSON.stringify(p.link)}`
      : `thermal:${p.host}:${p.port}`
    : `ipp:${deviceKey(p.device)}`;

/** Installed printers whose name looks like a receipt printer (same rule as the device list). */
const RECEIPT_NAME = /\b(pos|receipt|thermal|esc\/?pos|58|80|xp-|tm-|rp\d|hop-|tsp|ct-s|srp)/i;

/**
 * The printers a job can print on: the queue's default first, then the
 * other saved printers, then every printer found on the network.
 */
export function printerChoices(s: AutoPrintSettings, queue: QueueId, found: Discovered[], t: T, ports: Port[] = []): Choice[] {
  const list: Choice[] = [];
  const byKey = new Map<string, Choice>();
  const add = (p: PrinterProfile, label: string, d?: Discovered) => {
    const key = profileKey(p);
    const had = byKey.get(key);
    if (had) {
      had.found ??= d;
      return;
    }
    const c = { key, label, profile: p, found: d };
    byKey.set(key, c);
    list.push(c);
  };
  const def = s.queues[queue];
  if (def) add(def, t("pos.defaultLabel", { name: def.name }));
  for (const q of QUEUES) {
    const p = s.queues[q];
    if (p && q !== queue) add(p, p.name);
  }
  for (const d of found) {
    if (d.rawOnly) add(thermalProfile(d.host, 9100, d.name), `${d.name} · ${t("auto.thermal")}`, d);
    else if (d.printer)
      add(ippProfile({ host: d.host, name: d.name, hints: { esclRoot: d.esclRoot, ippResource: d.ippResource } }, d.name, queue), d.name, d);
  }
  // Receipt printers connected to this computer (USB, serial/Bluetooth, installed receipt queues).
  for (const p of ports) {
    if (p.kind === "queue" && !RECEIPT_NAME.test(p.label)) continue;
    add(localThermalProfile(p), `${p.label} · ${t(`devices.local_${p.kind}`)}`);
  }
  return list;
}

/**
 * POS jobs waiting for a yes/no, one at a time: the printer list (like the
 * device search) with the default printer suggested. Picking another one
 * offers to make it the default; then Print or Cancel.
 */
export default function PosJobsDialog({
  open,
  onClose,
  waiting,
  onDone,
  found,
  reach,
  searching,
  onSearch,
  ports = [],
}: {
  /** Printers connected to this computer (USB…). */
  ports?: Port[];
  open: boolean;
  onClose: () => void;
  waiting: WaitingJob[];
  /** A held job was printed or canceled: take it off the list. */
  onDone: (id: number) => void;
  found: Discovered[];
  reach: ReachMap;
  searching: boolean;
  onSearch: () => void;
}) {
  const { t } = useI18n();
  const snack = useSnackbar();
  const [s, setS] = useState<AutoPrintSettings>(loadAutoPrint);
  useEffect(() => {
    const reload = () => setS(loadAutoPrint());
    window.addEventListener(SETTINGS_EVENT, reload);
    return () => window.removeEventListener(SETTINGS_EVENT, reload);
  }, []);

  const w = waiting[0] ?? null;
  const queue: QueueId = w?.queue ?? "receipts";
  const choices = useMemo(() => printerChoices(s, queue, found, t, ports), [s, queue, found, t, ports]);
  const def = s.queues[queue];
  const defaultKey = def ? profileKey(def) : null;
  // The suggestion: the default printer, else the first one listed.
  const [picked, setPicked] = useState<string | null>(null);
  const chosen = choices.find((c) => c.key === picked) ?? choices[0] ?? null;
  const [makeDefault, setMakeDefault] = useState(true);
  const [busy, setBusy] = useState<null | "print" | "cancel">(null);
  const isNewDefault = !!chosen && chosen.key !== defaultKey;

  // Each new job starts again from the suggestion.
  const jobId = w?.job.id;
  useEffect(() => {
    setPicked(null);
    setMakeDefault(true);
  }, [jobId]);
  // Nothing left to answer: close.
  useEffect(() => {
    if (open && !w) onClose();
  }, [open, w, onClose]);

  async function print() {
    if (!w || !chosen) return;
    setBusy("print");
    if (isNewDefault && makeDefault) {
      setDefaultPrinter(queue, chosen.profile);
      snack(t("pos.defaultSaved", { name: chosen.profile.name }), { kind: "success" });
    }
    const r = await printRemoteJob(w.job, w.bytes, queue, chosen.profile, { retry: true });
    setBusy(null);
    if (r.ok) {
      snack(t("auto.printed", { name: w.job.name }), { kind: "success" });
      onDone(w.job.id);
    } else {
      // Stays here so it can go to another printer.
      snack(t("auto.failed", { name: w.job.name, detail: r.message ?? "" }), { kind: "error" });
    }
  }

  async function cancel() {
    if (!w) return;
    setBusy("cancel");
    await failRemoteJob(w.job, t("pos.canceledMessage"));
    setBusy(null);
    snack(t("pos.canceled", { name: w.job.name }));
    onDone(w.job.id);
  }

  const status = (c: Choice) => {
    if (!c.found) return null;
    const state = reachState(c.found, reach);
    const ms = reach[deviceKey(c.found)]?.ms;
    const text =
      state === "online" ? (ms != null ? t("devices.onlineMs", { ms: formatMs(ms) }) : t("devices.online")) : t(`devices.reach_${state}`);
    return (
      <span className={`reach reach-${state}`}>
        <span className="reach-dot" aria-hidden />
        {text}
      </span>
    );
  };
  const where = (c: Choice) =>
    c.profile.kind === "thermal"
      ? c.profile.link
        ? t(`devices.local_${c.profile.link.type === "queue" ? "queue" : c.profile.link.type}`)
        : `${c.profile.host}:${c.profile.port}`
      : c.found?.addresses[0] ?? c.profile.device.host;

  return (
    <Dialog
      open={open && !!w}
      onClose={busy ? () => {} : onClose}
      title={w ? t("pos.askTitle", { name: w.job.name }) : ""}
      icon="point_of_sale"
      actions={
        <>
          <Button variant="danger-text" icon="close" busy={busy === "cancel"} disabled={!!busy} onClick={cancel}>
            {t("pos.cancel")}
          </Button>
          <Button variant="text" disabled={!!busy} onClick={onClose}>
            {t("pos.later")}
          </Button>
          <Button icon="print" busy={busy === "print"} disabled={!chosen || !!busy} onClick={print}>
            {t("pos.print")}
          </Button>
        </>
      }
    >
      {w && (
        <>
          <p className="muted">
            {t("pos.from", { from: w.job.from, time: new Date(w.at).toLocaleTimeString() })}
            {w.job.copies && w.job.copies > 1 ? ` · ${t("pos.copies", { n: w.job.copies })}` : ""}
            {waiting.length > 1 ? ` · ${t("pos.moreWaiting", { n: waiting.length - 1 })}` : ""}
          </p>

          <div className="picker-head">
            <h3 className="title-m grow">{t("pos.choosePrinter")}</h3>
            <Button variant="text" icon="refresh" busy={searching} disabled={searching} onClick={onSearch}>
              {searching ? t("sidebar.searching") : t("devices.searchAgain")}
            </Button>
          </div>
          {searching && <LinearProgress label={t("sidebar.searching")} />}

          {choices.length === 0 ? (
            <p className="picker-note">{searching ? t("devices.lookingFor") : t("pos.noPrinters")}</p>
          ) : (
            <ul className="list plain pos-printers">
              {choices.map((c) => {
                const active = c.key === chosen?.key;
                const suggested = c.key === (defaultKey ?? choices[0].key);
                return (
                  <li key={c.key}>
                    <button
                      type="button"
                      className={active ? "list-row selected" : "list-row"}
                      onClick={() => setPicked(c.key)}
                      aria-pressed={active}
                      disabled={!!busy}
                    >
                      <Icon name={c.profile.kind === "thermal" ? "receipt_long" : "print"} className="lead" />
                      <span className="body">
                        <span className="headline">{c.profile.name}</span>
                        <span className="supporting">{where(c)}</span>
                        {status(c)}
                        {(suggested || c.key === defaultKey) && (
                          <span className="sources">
                            {c.key === defaultKey && <span className="source-chip last-used">{t("pos.default")}</span>}
                            {suggested && c.key !== defaultKey && <span className="source-chip last-used">{t("pos.suggested")}</span>}
                          </span>
                        )}
                      </span>
                      {active && <Icon name="check" />}
                    </button>
                  </li>
                );
              })}
            </ul>
          )}

          {chosen && isNewDefault && (
            <div className="pos-suggest">
              <Switch
                label={t("pos.makeDefault", { name: chosen.profile.name })}
                hint={t("pos.makeDefaultHint")}
                checked={makeDefault}
                onChange={setMakeDefault}
                disabled={!!busy}
              />
            </div>
          )}
        </>
      )}
    </Dialog>
  );
}
