import { useState } from "react";
import { deviceKey, Discovered, DiscoverySource, Port } from "../api";
import { Button, Field, Icon, IconButton, LinearProgress } from "../components";
import { parseRangeText, rangeProblem } from "../searchPrefs";
import { formatMs, ReachMap, reachState, sortByReach } from "../reach";
import { useI18n } from "../i18n";

/** Devices found on the network, plus a field to type an address. */
export default function DevicePicker({
  found,
  reach = {},
  searching,
  searchDone,
  current,
  onSearch,
  onPick,
  onManual,
  onForget,
  ranges,
  onRanges,
  lastUsed = null,
  local = [],
  onPickLocal,
}: {
  /** Printers connected to this computer (USB, serial/Bluetooth, installed). */
  local?: Port[];
  onPickLocal?: (p: Port) => void;
  found: Discovered[];
  /** Whether each printer answers and how fast; sorts the list closest first. */
  reach?: ReachMap;
  searching: boolean;
  searchDone: boolean;
  current: string | null;
  onSearch: () => void;
  onPick: (d: Discovered) => void;
  onManual: (host: string) => void;
  /** Remove a device from the list (and stop remembering it if it was typed in). */
  onForget: (d: Discovered) => void;
  /** Extra address ranges every search covers. */
  ranges: string[];
  onRanges: (r: string[]) => void;
  /** The device picked last time, labelled so it is easy to pick again. */
  lastUsed?: string | null;
}) {
  const { t } = useI18n();
  const [draft, setDraft] = useState("");
  const host = draft.trim();

  const kind = (d: Discovered) =>
    d.rawOnly
      ? t("devices.kindReceipt")
      : d.printer && d.scanner
        ? t("devices.kindBoth")
        : d.scanner
          ? t("devices.kindScanner")
          : t("devices.kindPrinter");
  const sourceLabel: Record<DiscoverySource, string> = {
    bonjour: t("devices.sourceBonjour"),
    network: t("devices.sourceNetwork"),
    installed: t("devices.sourceInstalled"),
    manual: t("devices.sourceManual"),
  };
  const [editRanges, setEditRanges] = useState(false);
  const [rangeText, setRangeText] = useState(ranges.join("\n"));
  const lines = parseRangeText(rangeText);
  const problems = lines.map((l) => [l, rangeProblem(l)] as const).filter(([, p]) => p);
  // Printers reached through the computer (USB) have no network address to show.
  const where = (d: Discovered) =>
    d.host === "localhost" ? t("devices.viaComputer") : (d.addresses[0] ?? d.host);

  return (
    <div>
      <div className="picker-head">
        <h2 className="title-m grow">{t("devices.onNetwork")}</h2>
        <Button variant="text" icon="refresh" busy={searching} disabled={searching} onClick={onSearch}>
          {searching ? t("sidebar.searching") : t("devices.searchAgain")}
        </Button>
      </div>
      {searching && <LinearProgress label={t("sidebar.searching")} />}

      {onPickLocal && <LocalPrinters ports={local} onPick={onPickLocal} />}

      <div className="picker-list">
        {found.length > 0 ? (
          <ul className="list plain">
            {sortByReach(found, reach).map((d) => {
              const key = deviceKey(d);
              const active = key === current;
              const state = reachState(d, reach);
              const ms = reach[key]?.ms;
              const status =
                state === "online"
                  ? ms != null
                    ? t("devices.onlineMs", { ms: formatMs(ms) })
                    : t("devices.online")
                  : t(`devices.reach_${state}`);
              return (
                <li key={key}>
                  <button
                    type="button"
                    className={active ? "list-row selected" : "list-row"}
                    onClick={() => onPick(d)}
                    aria-current={active || undefined}
                  >
                    <Icon name={d.rawOnly ? "receipt_long" : d.scanner && !d.printer ? "scanner" : "print"} className="lead" />
                    <span className="body">
                      <span className="headline">{d.name}</span>
                      <span className="supporting">
                        {kind(d)}, {where(d)}
                      </span>
                      <span className={`reach reach-${state}`}>
                        <span className="reach-dot" aria-hidden />
                        {status}
                      </span>
                      {((d.sources && d.sources.length > 0) || key === lastUsed) && (
                        <span className="sources">
                          {key === lastUsed && <span className="source-chip last-used">{t("devices.lastUsed")}</span>}
                          {(d.sources ?? []).map((s) => (
                            <span key={s} className="source-chip">
                              {sourceLabel[s] ?? s}
                            </span>
                          ))}
                        </span>
                      )}
                    </span>
                    {active && <Icon name="check" />}
                  </button>
                  {/* Any entry can be removed (a printer that's gone, a laptop's shared printer). */}
                  <IconButton icon="delete" label={t("devices.forget", { name: d.name })} onClick={() => onForget(d)} />
                </li>
              );
            })}
          </ul>
        ) : (
          <p className="picker-note">
            {searchDone ? t("sidebar.noneFound") : searching ? t("devices.lookingFor") : t("devices.notSearched")}
          </p>
        )}
      </div>

      <div className="picker-ranges">
        {editRanges ? (
          <>
            <Field
              label={t("devices.moreNetworks")}
              hint={problems.length ? t(`devices.range_${problems[0][1]}`, { range: problems[0][0] }) : t("devices.moreNetworksHint")}
              error={problems.length > 0}
            >
              <textarea
                rows={3}
                spellCheck={false}
                placeholder={"192.168.1.0/24\n10.0.5.20-10.0.5.60"}
                value={rangeText}
                onChange={(e) => setRangeText(e.target.value)}
              />
            </Field>
            <div className="row">
              <Button
                variant="text"
                onClick={() => {
                  setRangeText(ranges.join("\n"));
                  setEditRanges(false);
                }}
              >
                {t("common.cancel")}
              </Button>
              <Button
                variant="tonal"
                icon="search"
                disabled={problems.length > 0 || searching}
                onClick={() => {
                  onRanges(lines);
                  setEditRanges(false);
                }}
              >
                {t("devices.saveAndSearch")}
              </Button>
            </div>
          </>
        ) : (
          <Button variant="text" icon="lan" onClick={() => setEditRanges(true)}>
            {ranges.length ? t("devices.moreNetworksN", { n: ranges.length }) : t("devices.moreNetworksAdd")}
          </Button>
        )}
      </div>

      <form
        className="picker-manual"
        onSubmit={(e) => {
          e.preventDefault();
          if (host) onManual(host);
        }}
      >
        <Field label={t("devices.address")} hint={t("devices.addressHint")}>
          <input
            value={draft}
            placeholder={t("sidebar.hostPlaceholder")}
            spellCheck={false}
            autoCapitalize="off"
            autoCorrect="off"
            onChange={(e) => setDraft(e.target.value)}
          />
        </Field>
        <Button type="submit" variant="tonal" disabled={!host || host === current}>
          {t("sidebar.use")}
        </Button>
      </form>
    </div>
  );
}

/** Installed printers whose name looks like a receipt printer. */
const RECEIPT_NAME = /\b(pos|receipt|thermal|esc\/?pos|58|80|xp-|tm-|rp\d|hop-|tsp|ct-s|srp)/i;

/**
 * Printers connected to this computer: USB and serial/Bluetooth always;
 * installed printers only when they look like receipt printers (receipt
 * printing sends raw ESC/POS, which an office printer would print as junk),
 * unless "show all" is chosen.
 */
function LocalPrinters({ ports, onPick }: { ports: Port[]; onPick: (p: Port) => void }) {
  const { t } = useI18n();
  const [all, setAll] = useState(false);
  const shown = ports.filter((p) => p.kind !== "queue" || all || RECEIPT_NAME.test(p.label));
  const hidden = ports.length - shown.length;
  const kindLabel = (k: string) => t(`devices.local_${k}`);
  return (
    <div className="picker-local">
      <h2 className="title-m">{t("devices.onThisComputer")}</h2>
      {shown.length > 0 ? (
        <ul className="list plain">
          {shown.map((p) => (
            <li key={`${p.kind}:${p.label}`}>
              <button type="button" className="list-row" onClick={() => onPick(p)}>
                <Icon name={p.kind === "queue" ? "print" : p.kind === "bluetooth" ? "bluetooth" : "usb"} className="lead" />
                <span className="body">
                  <span className="headline">{p.label}</span>
                  <span className="supporting">{kindLabel(p.kind)}</span>
                </span>
              </button>
            </li>
          ))}
        </ul>
      ) : (
        <p className="picker-note">
          {t(/Windows/.test(navigator.userAgent) ? "devices.noLocalReceiptWindows" : "devices.noLocalReceipt")}
        </p>
      )}
      {hidden > 0 && (
        <Button variant="text" icon="visibility" onClick={() => setAll(true)}>
          {t("devices.showAllLocal", { n: hidden })}
        </Button>
      )}
    </div>
  );
}
