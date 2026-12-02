import { useEffect, useState } from "react";
import { api } from "../api";
import { Button, Field, Icon } from "../components";
import { useI18n } from "../i18n";

const IPV4 = /^(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})$/;

const toNum = (ip: string) => {
  const m = IPV4.exec(ip.trim());
  if (!m) return null;
  const parts = m.slice(1).map(Number);
  if (parts.some((p) => p > 255)) return null;
  return ((parts[0] << 24) >>> 0) + (parts[1] << 16) + (parts[2] << 8) + parts[3];
};

/** "192.168.0.180"/24 → "192.168.0." (the part a printer's address must share). */
function rangeLabel(ip: string, prefix: number) {
  const parts = ip.split(".");
  const keep = Math.max(1, Math.min(3, Math.floor(prefix / 8)));
  return `${parts.slice(0, keep).join(".")}.`;
}

function sameNetwork(ip: string, nets: [string, number][]) {
  const a = toNum(ip);
  if (a === null) return null;
  return nets.some(([net, prefix]) => {
    const b = toNum(net);
    if (b === null) return false;
    const mask = prefix === 0 ? 0 : (0xffffffff << (32 - prefix)) >>> 0;
    return (a & mask) >>> 0 === (b & mask) >>> 0;
  });
}

/**
 * Add a network receipt printer by its address: checks the address against
 * this computer's own networks as it is typed, checks the printer answers
 * before using it, and explains the self-test page that shows its address.
 */
export default function ReceiptFinder({ onUse }: { onUse: (host: string, port: number) => void }) {
  const { t } = useI18n();
  const [host, setHost] = useState("");
  const [port, setPort] = useState("9100");
  const [nets, setNets] = useState<[string, number][]>([]);
  const [checking, setChecking] = useState(false);
  const [noAnswer, setNoAnswer] = useState<string | null>(null);
  const [guide, setGuide] = useState(false);

  useEffect(() => {
    api.localNetworks().then(setNets, () => setNets([]));
  }, []);

  const here = nets[0] ? rangeLabel(nets[0][0], nets[0][1]) : null;
  const ok = sameNetwork(host, nets);
  const otherRange = ok === false && nets.length > 0;

  async function use(force = false) {
    const h = host.trim();
    const p = Number(port) || 9100;
    if (!force) {
      setChecking(true);
      setNoAnswer(null);
      try {
        const [r] = await api.reach([h]);
        if (!r?.online) {
          setNoAnswer(h);
          return;
        }
      } catch {
        /* can't check: use it anyway */
      } finally {
        setChecking(false);
      }
    }
    setNoAnswer(null);
    onUse(h, p);
  }

  return (
    <div className="receipt-finder">
      <div className="grid-2">
        <Field
          label={t("auto.thermalHost")}
          hint={here ? t("receiptFinder.hintHere", { range: here }) : t("auto.thermalHostHint")}
        >
          <input
            value={host}
            placeholder={here ? `${here}50` : "192.168.0.50"}
            spellCheck={false}
            onChange={(e) => {
              setHost(e.target.value.trim());
              setNoAnswer(null);
            }}
          />
        </Field>
        <div className="row">
          <Field label={t("auto.port")} dense>
            <input inputMode="numeric" value={port} onChange={(e) => setPort(e.target.value.replace(/\D/g, ""))} />
          </Field>
          <Button variant="outlined" busy={checking} disabled={!host || checking} onClick={() => use()}>
            {t("sidebar.use")}
          </Button>
        </div>
      </div>

      {otherRange && (
        <p className="finder-note warn">
          <Icon name="warning" /> {t("receiptFinder.otherRange", { ip: host, range: here ?? "" })}
        </p>
      )}
      {noAnswer && (
        <p className="finder-note warn">
          <Icon name="wifi_off" /> {t("receiptFinder.noAnswer", { ip: noAnswer })}{" "}
          <button type="button" className="link-like" onClick={() => use(true)}>
            {t("receiptFinder.useAnyway")}
          </button>
        </p>
      )}

      <button type="button" className="link-like finder-toggle" aria-expanded={guide} onClick={() => setGuide((g) => !g)}>
        <Icon name={guide ? "expand_less" : "help"} /> {t("receiptFinder.title")}
      </button>
      {guide && (
        <ol className="finder-steps">
          <li>{t("receiptFinder.step1")}</li>
          <li>{t("receiptFinder.step2")}</li>
          <li>{here ? t("receiptFinder.step3", { range: here }) : t("receiptFinder.step3Plain")}</li>
          <li>{t("receiptFinder.step4", { range: here ?? "" })}</li>
        </ol>
      )}
    </div>
  );
}
