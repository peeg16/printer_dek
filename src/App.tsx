import { lazy, Suspense, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import {
  api,
  AppError,
  Device,
  deviceKey,
  DeviceProfile,
  Discovered,
  reachAddress,
  RemoteJob,
  Port,
  ServiceStatus,
  toAppError,
  VirtualStatus,
} from "./api";
import { Button, Dialog, EmptyState, Icon, LinearProgress, useErrorText } from "./components";
import { SnackbarProvider, useSnackbar } from "./snackbar";
import { I18nProvider, useI18n } from "./i18n";
import { ActivityProvider, useActivities } from "./activity";
import { storageGet, storageSet } from "./storage";
import { retainKnownScanner } from "./deviceProfile";
import DevicePicker from "./views/Devices";
import logoMark from "./assets/logo-mark.png";
import { isLocal, ReachMap } from "./reach";
import { dropStale, mergeFound } from "./foundList";
import OverviewView from "./views/Overview";
import EmailProfiles from "./views/EmailProfiles";
import ScanToEmail from "./views/ScanToEmail";
import ScanView from "./views/Scan";
import CloseGuard from "./CloseGuard";
import AutoPrint from "./views/AutoPrint";
import PosJobsDialog from "./views/PosJobs";
import { startCloud } from "./cloud";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { loadAutoPrint, receiveRemoteJob, serviceConfig, WaitingJob, failRemoteJob, patchAutoPrint } from "./autoPrint";
import { forgetManual, loadManual, loadRanges, rememberManual, saveRanges, scanExtras } from "./searchPrefs";
import type { SourceDoc } from "./printing";
// Printing pulls in pdf.js and pdf-lib: load it with the tab.
const PrintView = lazy(() => import("./views/Print"));
import "./App.css";

type Tab = "overview" | "print" | "scan" | "profiles" | "scan-to-email" | "auto";

/** How often the device list refreshes itself in the background. */
const REFRESH_EVERY_MS = 60_000;

function loadDevice(): Device | null {
  try {
    const raw = storageGet("device");
    return raw ? (JSON.parse(raw) as Device) : null;
  } catch {
    return null;
  }
}

// What each known device supports, so picking it again opens at once; the
// probe then runs in the background and updates it.
function loadProfiles(): Record<string, DeviceProfile> {
  try {
    return JSON.parse(storageGet("profiles") ?? "{}") as Record<string, DeviceProfile>;
  } catch {
    return {};
  }
}

function saveProfile(host: string, p: DeviceProfile) {
  storageSet("profiles", JSON.stringify({ ...loadProfiles(), [host]: p }));
}

export default function App() {
  return (
    <I18nProvider>
      <SnackbarProvider>
        <ActivityProvider>
          <CloseGuard />
          <Shell />
        </ActivityProvider>
      </SnackbarProvider>
    </I18nProvider>
  );
}

function Shell() {
  const { t } = useI18n();
  const errorText = useErrorText();
  // Every launch starts on the search page: nothing is selected until the
  // user picks a printer. The last one used is only labelled in the list.
  const [device, setDevice] = useState<Device | null>(null);
  const [lastUsed, setLastUsed] = useState(() => {
    const d = loadDevice();
    return d ? deviceKey(d) : null;
  });
  const snack = useSnackbar();
  const [profile, setProfile] = useState<DeviceProfile | null>(null);
  // Probing a device we already know: its screens stay usable meanwhile.
  const [refreshing, setRefreshing] = useState(false);
  const [probeError, setProbeError] = useState<AppError | null>(null);
  const [probing, setProbing] = useState(false);
  const [probeNonce, setProbeNonce] = useState(0);
  const [pickerOpen, setPickerOpen] = useState(false);
  const [tab, setTab] = useState<Tab>(() => (storageGet("tab") as Tab) ?? "overview");
  const [found, setFound] = useState<Discovered[]>(() => {
    try {
      // Tidies duplicates saved by earlier versions.
      return mergeFound([], JSON.parse(storageGet("found") ?? "[]") as Discovered[], null);
    } catch {
      return [];
    }
  });
  // Documents sent to the print screen from elsewhere (the scan).
  const [toPrint, setToPrint] = useState<SourceDoc[]>([]);
  const takeToPrint = useCallback(() => setToPrint([]), []);
  const searchingRef = useRef(false);
  const [searching, setSearching] = useState(false);
  const [searchDone, setSearchDone] = useState(false);

  // ---- print service for other programs (billing, POS, …)
  const [serviceStatus, setServiceStatus] = useState<ServiceStatus | null>(null);
  const [virtualStatus, setVirtualStatus] = useState<VirtualStatus | null>(null);
  // Jobs print one at a time, in the order they arrive.
  const remoteQueue = useRef<Promise<unknown>>(Promise.resolve());
  // "May this web site print here?": shown once per site.
  const [siteAsk, setSiteAsk] = useState<{ site: string; answer: (ok: boolean) => void } | null>(null);
  const askSite = (site: string) =>
    new Promise<boolean>((resolve) => {
      setSiteAsk({ site, answer: resolve });
      const win = getCurrentWindow();
      win.unminimize().catch(() => {});
      win.setFocus().catch(() => {});
    });
  const answerSite = (ok: boolean) => {
    siteAsk?.answer(ok);
    setSiteAsk(null);
  };
  // POS jobs waiting for Print / Cancel ("Ask before printing").
  const [waiting, setWaiting] = useState<WaitingJob[]>([]);
  const [posOpen, setPosOpen] = useState(false);
  const jobDone = useCallback((id: number) => setWaiting((l) => l.filter((w) => w.job.id !== id)), []);
  const closePos = useCallback(() => setPosOpen(false), []);
  useEffect(() => {
    const s = loadAutoPrint();
    (s.enabled ? api.serviceStart(serviceConfig(s)) : api.serviceStatus())
      .then(setServiceStatus)
      .catch((e) => {
        snack(t("auto.startFailed", { detail: toAppError(e).message }), { kind: "error" });
        api.serviceStatus().then(setServiceStatus, () => {});
      });
    (s.virtualEnabled ? api.virtualStart(s.virtualPort) : api.virtualStatus())
      .then(setVirtualStatus)
      .catch((e) => {
        snack(t("auto.virtualFailed", { detail: toAppError(e).message }), { kind: "error" });
        api.virtualStatus().then(setVirtualStatus, () => {});
      });
    // Bills from a POS on another network (cloud relay) come in as remote jobs too.
    const stopCloud = startCloud();
    // Start with the computer, once by default: a POS can always reach DragonPrinter.
    if (storageGet("autostartDefaulted") !== "1") {
      api.autostartSet(true).catch(() => {});
      storageSet("autostartDefaulted", "1");
    }
    const un = listen<RemoteJob>("remote-job", (e) => {
      const job = e.payload;
      remoteQueue.current = remoteQueue.current.then(async () => {
        // A web POS on this computer printing without the API key: ask once
        // whether that site may print, then remember.
        if (job.site && !loadAutoPrint().allowedSites.includes(job.site)) {
          if (!(await askSite(job.site))) {
            await failRemoteJob(job, t("site.refusedMessage"));
            snack(t("site.refused", { site: job.site }), { kind: "warning" });
            return;
          }
          patchAutoPrint({ allowedSites: [...loadAutoPrint().allowedSites, job.site] });
          snack(t("site.allowed", { site: job.site }), { kind: "success" });
        }
        try {
          const r = await receiveRemoteJob(job);
          if (!r.held) {
            snack(t("auto.printed", { name: job.name }), { kind: "success" });
            return;
          }
          // Waits under the bell: bring the window up for the cashier.
          setWaiting((l) => [...l, r.waiting]);
          if (r.reason === "failed") snack(t("pos.printFailed", { name: job.name, detail: r.message ?? "" }), { kind: "error" });
          else snack(t(r.reason === "noDefault" ? "pos.chooseFirst" : "pos.arrived", { name: job.name }), { kind: "warning" });
          const win = getCurrentWindow();
          win.unminimize().catch(() => {});
          win.setFocus().catch(() => {});
        } catch (err) {
          snack(t("pos.holdFailed", { name: job.name, detail: toAppError(err).message }), { kind: "error" });
        }
      });
    });
    return () => {
      un.then((f) => f());
      stopCloud();
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // Printers connected to this computer (USB, serial/Bluetooth, installed).
  const [ports, setPorts] = useState<Port[]>([]);
  const [localPort, setLocalPort] = useState<Port | null>(null);
  const refreshPorts = useCallback(() => {
    api.listPorts().then(setPorts, () => setPorts([]));
  }, []);
  useEffect(refreshPorts, [refreshPorts]);

  const connect = useCallback((d: Device) => {
    setLocalPort(null);
    // Drop the previous printer's features at once, so its screens (Overview…)
    // never run for the new one before its own features are known.
    setProfile(null);
    setDevice(d);
    setLastUsed(deviceKey(d));
    setPickerOpen(false);
    storageSet("device", JSON.stringify(d));
  }, []);

  // Probe what the device supports whenever it changes (or on retry). A known
  // device opens right away with what it supported last time.
  useEffect(() => {
    if (!device) return;
    // A printer on this computer (USB…): nothing to probe on the network; it
    // takes raw receipt printing, so it opens on Auto print.
    if (device.host.startsWith("local:")) {
      setProfile({
        model: device.name ?? null,
        features: { ipp: false, escl: false, wsscan: false, ledm: false, emailProfiles: false, raw: true },
        scanProtocol: null,
        wsscanUrl: null,
      });
      setProbeError(null);
      setProbing(false);
      setRefreshing(false);
      return;
    }
    let cancelled = false;
    const key = deviceKey(device);
    const cached = loadProfiles()[key] ?? null;
    setProfile(cached);
    setProbeError(null);
    setProbing(!cached);
    setRefreshing(!!cached);
    api
      .probe(device)
      .then((p) => {
        if (cancelled) return;
        // A UDP discovery timeout is not proof that a known scanner disappeared.
        const next = retainKnownScanner(loadProfiles()[key] ?? cached, p);
        saveProfile(key, next);
        // Same answer: keep the object so the screens don't reload.
        setProfile((old) => (old && JSON.stringify(old) === JSON.stringify(next) ? old : next));
      })
      .catch((e) => {
        if (cancelled) return;
        if (cached) snack(t("devices.refreshFailed", { name: device.name ?? device.host }), { kind: "warning" });
        else setProbeError(toAppError(e));
      })
      .finally(() => {
        if (cancelled) return;
        setProbing(false);
        setRefreshing(false);
      });
    return () => {
      cancelled = true;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [device, probeNonce]);

  // `quiet`: a background refresh, which updates the list without the
  // progress bar or the "searching" state.
  const search = useCallback(async (quiet = false) => {
    if (searchingRef.current) return;
    searchingRef.current = true;
    if (!quiet) {
      setSearching(true);
      setSearchDone(false);
    }
    // Merge live results into what we already know; keep earlier finds
    // because slow devices don't always answer every browse.
    // Printers behind the local CUPS server are listed by every search, so
    // only keep those in the latest list: one that disappeared was merged
    // into its network entry or removed from the computer.
    const merge = (list: Discovered[]) =>
      setFound((prev) => {
        const kept = list.some(isLocal) ? prev.filter((d) => !isLocal(d)) : prev;
        // Fresh finds replace older entries for the same printer (a bare IP
        // from an earlier scan, the queue installed on this computer).
        const byKey = new Map(mergeFound(kept, list).map((d) => [deviceKey(d), d]));
        // Printers added by hand stay listed, labelled, whatever a search finds.
        for (const m of loadManual()) {
          const key = deviceKey(m);
          const hit = byKey.get(key) ?? [...byKey.values()].find((d) => d.addresses.includes(m.host));
          if (hit) {
            const sources = [...new Set([...(hit.sources ?? []), "manual" as const])];
            byKey.delete(deviceKey(hit));
            byKey.set(deviceKey(hit), { ...hit, sources });
          } else {
            byKey.set(key, m);
          }
        }
        const next = [...byKey.values()].sort((a, b) => a.name.localeCompare(b.name));
        storageSet("found", JSON.stringify(next));
        return next;
      });
    const un = await listen<Discovered[]>("discovery-update", (e) => merge(e.payload));
    try {
      merge(await api.discover(scanExtras()));
    } catch {
      /* shown as "none found" */
    } finally {
      un();
      // Devices no search has found for days are gone (e.g. a printer shared from a laptop that left).
      setFound((prev) => {
        const next = dropStale(prev);
        if (next.length === prev.length) return prev;
        storageSet("found", JSON.stringify(next));
        return next;
      });
      searchingRef.current = false;
      setSearching(false);
      setSearchDone(true);
    }
  }, []);

  // `.local` names → addresses for the backend (from the saved list at start,
  // then every search), so Windows reaches Bonjour printers by IP.
  useEffect(() => {
    api.rememberHosts(found.map(({ host, addresses }) => ({ host, addresses }))).catch(() => {});
  }, [found]);

  // Whether each listed printer answers, and how fast: rechecked whenever
  // the list changes (the background refresh, so about every minute).
  const [reach, setReach] = useState<ReachMap>({});
  useEffect(() => {
    const net = found.filter((d) => !isLocal(d));
    if (!net.length) return;
    let cancelled = false;
    const timer = window.setTimeout(() => {
      api
        .reach(net.map(reachAddress))
        .then((rs) => {
          if (cancelled) return;
          const byAddr = new Map(rs.map((r) => [r.host, r]));
          setReach(() => {
            const next: ReachMap = {};
            for (const d of net) {
              const r = byAddr.get(reachAddress(d));
              if (r) next[deviceKey(d)] = r;
            }
            return next;
          });
        })
        .catch(() => {});
    }, 600);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [found]);

  // Look for devices on every launch, then keep the list fresh in the
  // background so printers switched on later still show up.
  useEffect(() => {
    search();
    const timer = window.setInterval(() => search(true), REFRESH_EVERY_MS);
    return () => window.clearInterval(timer);
  }, [search]);

  function openPicker() {
    setPickerOpen(true);
    if (!searchDone && !searching) search();
  }

  function selectTab(tb: Tab) {
    setTab(tb);
    storageSet("tab", tb);
  }

  // Scanner calls need the protocol/URL found by the probe.
  const scanDevice = useMemo<Device | null>(
    () =>
      device && profile
        ? { ...device, hints: { ...device.hints, scanProtocol: profile.scanProtocol, wsscanUrl: profile.wsscanUrl } }
        : null,
    [device, profile],
  );

  const f = profile?.features;
  // Only raw printing (port 9100): a POS receipt printer. No status to show,
  // so it opens on Auto print.
  const rawOnly = !!f?.raw && !f.ipp && !f.escl && !f.wsscan && !f.ledm;
  const tabs: { id: Tab; label: string; icon: string; show: boolean }[] = [
    { id: "overview", label: t("tabs.overview"), icon: "dashboard", show: !rawOnly },
    { id: "print", label: t("tabs.print"), icon: "print", show: !!f?.ipp },
    { id: "scan", label: t("tabs.scan"), icon: "document_scanner", show: !!profile?.scanProtocol },
    { id: "profiles", label: t("tabs.profiles"), icon: "contact_mail", show: !!f?.emailProfiles },
    { id: "scan-to-email", label: t("tabs.scanToEmail"), icon: "forward_to_inbox", show: !!f?.emailProfiles },
    { id: "auto", label: t("tabs.auto"), icon: "bolt", show: !!f?.ipp || rawOnly },
  ];
  const visible = tabs.filter((x) => x.show);
  const activeTab = visible.some((x) => x.id === tab) ? tab : (visible[0]?.id ?? "overview");
  const activities = useActivities();

  // Screens stay mounted once opened (just hidden), so work they started —
  // a scan, a print, files being added — keeps its state when you look at
  // another screen. A new device starts fresh.
  const [opened, setOpened] = useState<{ host: string | null; tabs: Tab[] }>({ host: null, tabs: [] });
  const host = device?.host ?? null;
  const openedTabs = opened.host === host ? opened.tabs : [];
  useEffect(() => {
    setOpened((o) =>
      o.host === host
        ? o.tabs.includes(activeTab)
          ? o
          : { host, tabs: [...o.tabs, activeTab] }
        : { host, tabs: [activeTab] },
    );
  }, [host, activeTab]);
  const shown = (id: Tab) => activeTab === id || openedTabs.includes(id);
  const deviceName = device ? profile?.model ?? device.name ?? device.host : null;

  // POS jobs waiting for Print / Cancel: in the side nav, or on the
  // "Find your printer" page while no device is open.
  const posBell = (
    <button
      type="button"
      className={waiting.length ? "pos-bell ripple has-jobs" : "pos-bell ripple"}
      onClick={() => setPosOpen(true)}
      disabled={!waiting.length}
      aria-label={t("pos.bell", { n: waiting.length })}
      title={t("pos.bell", { n: waiting.length })}
    >
      <Icon name="notifications" fill={waiting.length > 0} />
      {waiting.length > 0 && <span className="pos-count">{waiting.length > 99 ? "99+" : waiting.length}</span>}
    </button>
  );

  const picker = (
    <DevicePicker
      found={found}
      reach={reach}
      searching={searching}
      searchDone={searchDone}
      current={device ? deviceKey(device) : null}
      onSearch={() => {
        search();
        refreshPorts();
      }}
      local={ports}
      onPickLocal={(p) => {
        connect({ host: `local:${p.kind}:${p.label}`, name: p.label, hints: {} });
        setLocalPort(p);
      }}
      onPick={(d) =>
        connect({ host: d.host, name: d.name, hints: { esclRoot: d.esclRoot, ippResource: d.ippResource } })
      }
      onManual={(host) => {
        rememberManual(host);
        setFound((prev) => (prev.some((d) => d.host === host) ? prev : [...prev, ...loadManual().filter((m) => m.host === host)]));
        connect({ host, hints: {} });
      }}
      onForget={(d) => {
        // Remove it from the list (a search finds it again if it is really there).
        if (d.sources?.includes("manual")) forgetManual(d.host);
        setFound((prev) => {
          const key = deviceKey(d);
          const next = prev.filter((x) => deviceKey(x) !== key);
          storageSet("found", JSON.stringify(next));
          return next;
        });
        if (lastUsed === deviceKey(d)) setLastUsed(null);
      }}
      lastUsed={lastUsed}
      ranges={loadRanges()}
      onRanges={(r) => {
        saveRanges(r);
        search();
      }}
    />
  );

  return (
    <div className="app">
      <nav className="drawer" aria-label={t("app.navigation")}>
        <div className="brand">
          <img className="brand-mark" src={logoMark} alt="" aria-hidden />
          <span className="brand-name">DragonPrinter</span>
          {device && posBell}
        </div>

        <button
          type="button"
          className="device-switch"
          onClick={openPicker}
          aria-label={t("devices.change")}
          title={device ? device.host : t("devices.choose")}
        >
          <Icon name="print_connect" fill={!!profile} />
          <span className="device-switch-text">
            {device ? (
              <>
                <span className="title-s">{deviceName}</span>
                <span className="body-s muted">{device.host}</span>
              </>
            ) : (
              <span className="title-s">{t("devices.choose")}</span>
            )}
          </span>
          <Icon name="unfold_more" />
        </button>

        {device && (
          <button
            type="button"
            className="nav-item back-to-list"
            onClick={() => {
              setDevice(null);
              setPickerOpen(false);
              setProbeError(null);
            }}
          >
            <span className="nav-icon">
              <Icon name="arrow_back" />
            </span>
            <span className="nav-label">{t("devices.backToList")}</span>
          </button>
        )}


        {device &&
          profile &&
          visible.map((x) => (
            <button
              key={x.id}
              type="button"
              className={activeTab === x.id ? "nav-item active" : "nav-item"}
              aria-current={activeTab === x.id ? "page" : undefined}
              onClick={() => selectTab(x.id)}
            >
              <span className="nav-icon">
                <Icon name={x.icon} />
                {activities.some((a) => a.tab === x.id) && (
                  <span
                    className={activities.some((a) => a.tab === x.id && a.needsYou) ? "nav-badge attention" : "nav-badge"}
                    aria-hidden
                  />
                )}
              </span>
              <span className="nav-label">{x.label}</span>
            </button>
          ))}

        {activities.length > 0 && (
          <div className="activities" role="status" aria-live="polite">
            {activities.map((a) => (
              <button
                key={a.tab + a.label}
                type="button"
                className={a.needsYou ? "activity attention" : "activity"}
                onClick={() => selectTab(a.tab as Tab)}
                title={a.detail ? `${a.label}: ${a.detail}` : a.label}
              >
                <Icon name={a.needsYou ? a.icon : "progress_activity"} className={a.needsYou ? undefined : "spin"} />
                <span className="activity-text">
                  <span className="title-s">{a.label}</span>
                  {a.detail && <span className="body-s">{a.detail}</span>}
                </span>
              </button>
            ))}
          </div>
        )}

      </nav>

      <main className="pane">
        {!device ? (
          <div className="welcome">
            <div className="welcome-head">
              <h1>{t("welcome.title")}</h1>
              {posBell}
            </div>
            <p className="body-l muted">{t("welcome.body")}</p>
            <div className="card">{picker}</div>
          </div>
        ) : probing ? (
          <>
            <div className="top-progress">
              <LinearProgress label={t("sidebar.connecting")} />
            </div>
            <div className="connecting">
              <h1>{t("devices.connecting", { name: device.name ?? device.host })}</h1>
              <p className="muted">{t("devices.connectingBody")}</p>
            </div>
          </>
        ) : probeError || !profile ? (
          <div className="page">
            <EmptyState
              error
              icon="print_disabled"
              title={t("devices.failed", { name: device.name ?? device.host })}
              body={probeError ? errorText(probeError) : undefined}
            >
              <Button icon="refresh" onClick={() => setProbeNonce((n) => n + 1)}>
                {t("common.retry")}
              </Button>
              <Button variant="outlined" onClick={openPicker}>
                {t("devices.chooseOther")}
              </Button>
            </EmptyState>
          </div>
        ) : (
          <>
            {refreshing && (
              <div className="top-progress refresh-progress">
                <LinearProgress label={t("sidebar.connecting")} />
              </div>
            )}
            {shown("overview") && (
              <div className="tab-panel" hidden={activeTab !== "overview"}>
                <OverviewView key={device.host} device={device} profile={profile} onPickDevice={openPicker} />
              </div>
            )}
            {shown("print") && f?.ipp && (
              <div className="tab-panel" hidden={activeTab !== "print"}>
                <Suspense
                  fallback={
                    <div className="top-progress">
                      <LinearProgress label={t("common.loading")} />
                    </div>
                  }
                >
                  <PrintView
                    key={device.host}
                    active={activeTab === "print"}
                    device={device}
                    deviceName={deviceName ?? device.host}
                    incoming={toPrint}
                    onIncomingTaken={takeToPrint}
                  />
                </Suspense>
              </div>
            )}
            {shown("scan") && scanDevice && (
              <div className="tab-panel" hidden={activeTab !== "scan"}>
                <ScanView
                  key={device.host}
                  active={activeTab === "scan"}
                  device={scanDevice}
                  onPrint={
                    f?.ipp
                      ? (doc) => {
                          setToPrint((d) => [...d, doc]);
                          selectTab("print");
                        }
                      : undefined
                  }
                />
              </div>
            )}
            {shown("profiles") && f?.emailProfiles && (
              <div className="tab-panel" hidden={activeTab !== "profiles"}>
                <EmailProfiles key={device.host} host={device.host} />
              </div>
            )}
            {shown("scan-to-email") && f?.emailProfiles && (
              <div className="tab-panel" hidden={activeTab !== "scan-to-email"}>
                <ScanToEmail key={device.host} host={device.host} />
              </div>
            )}
            {shown("auto") && (f?.ipp || rawOnly) && (
              <div className="tab-panel" hidden={activeTab !== "auto"}>
                <AutoPrint
                  key={deviceKey(device)}
                  device={device}
                  deviceName={deviceName ?? device.host}
                  ledm={!!f?.ledm}
                  status={serviceStatus}
                  onStatus={setServiceStatus}
                  virtualStatus={virtualStatus}
                  onVirtualStatus={setVirtualStatus}
                  found={found}
                  rawOnly={rawOnly}
                  localPort={localPort}
                />
              </div>
            )}
          </>
        )}
      </main>

      <Dialog
        open={!!siteAsk}
        onClose={() => answerSite(false)}
        title={t("site.title")}
        icon="point_of_sale"
        small
        actions={
          <>
            <Button variant="text" onClick={() => answerSite(false)}>
              {t("site.deny")}
            </Button>
            <Button icon="check" onClick={() => answerSite(true)}>
              {t("site.allow")}
            </Button>
          </>
        }
      >
        <p>{t("site.body", { site: siteAsk?.site.replace(/^https?:\/\//, "") ?? "" })}</p>
      </Dialog>

      <PosJobsDialog
        open={posOpen}
        onClose={closePos}
        waiting={waiting}
        onDone={jobDone}
        found={found}
        reach={reach}
        searching={searching}
        onSearch={() => {
          search();
          refreshPorts();
        }}
        ports={ports}
      />

      <Dialog
        open={pickerOpen && !!device}
        onClose={() => setPickerOpen(false)}
        title={t("devices.title")}
        actions={
          <Button variant="text" onClick={() => setPickerOpen(false)}>
            {t("common.close")}
          </Button>
        }
      >
        {picker}
      </Dialog>
    </div>
  );
}
