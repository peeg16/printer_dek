import { useEffect, useState } from "react";
import { Button, Field, Icon } from "../components";
import { useI18n } from "../i18n";
import { useSnackbar } from "../snackbar";
import { DEFAULT_CLOUD_SERVER, loadAutoPrint, patchAutoPrint } from "../autoPrint";
import { CLOUD_EVENT, cloudStatus, CloudStatus, testCloud } from "../cloud";

/**
 * "Connect a POS on another network": this location's DragonPrinter collects
 * bills from the cloud relay, so a POS anywhere can print here.
 */
export default function CloudCard() {
  const { t } = useI18n();
  const snack = useSnackbar();
  const saved = loadAutoPrint().cloud;
  const [server, setServer] = useState(saved.server || DEFAULT_CLOUD_SERVER);
  const [key, setKey] = useState(saved.key);
  const [enabled, setEnabled] = useState(saved.enabled);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [st, setSt] = useState<CloudStatus>(cloudStatus);

  useEffect(() => {
    const on = () => setSt(cloudStatus());
    window.addEventListener(CLOUD_EVENT, on);
    return () => window.removeEventListener(CLOUD_EVENT, on);
  }, []);

  async function connect() {
    const next = { enabled: true, server: server.trim() || DEFAULT_CLOUD_SERVER, key: key.trim() };
    setBusy(true);
    setError(null);
    try {
      const name = await testCloud(next);
      patchAutoPrint({ cloud: next });
      setEnabled(true);
      snack(t("cloud.connected", { name }), { kind: "success" });
    } catch (e) {
      setError(t("cloud.connectFailed", { detail: e instanceof Error ? e.message : String(e) }));
    } finally {
      setBusy(false);
    }
  }

  function disconnect() {
    patchAutoPrint({ cloud: { ...loadAutoPrint().cloud, enabled: false } });
    setEnabled(false);
  }

  const time = (ms: number | null) => (ms ? new Date(ms).toLocaleTimeString() : "—");
  const live = enabled && st.state !== "off";

  return (
    <div className="card form-card">
      <section className="form-section">
        <h2 className="form-legend">
          <Icon name="cloud" /> {t("cloud.title")}
        </h2>
        <p className="muted">{t("cloud.hint")}</p>

        {live ? (
          <>
            <p className={st.state === "error" ? "cloud-state bad" : "cloud-state ok"}>
              <Icon name={st.state === "error" ? "cloud_off" : st.state === "connected" ? "cloud_done" : "cloud_sync"} />
              <span>
                {st.state === "connected"
                  ? t("cloud.on", { name: st.location ?? "", time: time(st.lastCheck) })
                  : st.state === "connecting"
                    ? t("cloud.connecting")
                    : t("cloud.offline", { detail: st.message ?? "" })}
                {st.printed > 0 && ` · ${t("cloud.printed", { n: st.printed })}`}
              </span>
            </p>
            <div className="row wrap">
              <Button variant="outlined" icon="link_off" onClick={disconnect}>
                {t("cloud.disconnect")}
              </Button>
            </div>
          </>
        ) : (
          <>
            <Field label={t("cloud.key")} hint={t("cloud.keyHint")}>
              <input
                value={key}
                placeholder="dp_…"
                spellCheck={false}
                autoCapitalize="off"
                autoCorrect="off"
                onChange={(e) => setKey(e.target.value)}
              />
            </Field>
            <Field label={t("cloud.server")} hint={t("cloud.serverHint")}>
              <input
                value={server}
                spellCheck={false}
                autoCapitalize="off"
                autoCorrect="off"
                onChange={(e) => setServer(e.target.value)}
              />
            </Field>
            {error && <p className="cloud-state bad">{error}</p>}
            <div className="row wrap">
              <Button icon="cloud" busy={busy} disabled={busy || !key.trim().startsWith("dp_")} onClick={connect}>
                {t("cloud.connect")}
              </Button>
            </div>
          </>
        )}
      </section>
    </div>
  );
}
