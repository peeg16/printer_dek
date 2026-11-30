# DragonPrinter

**POS and office printing without drivers — by DRAGONCODER.**

DragonPrinter is a desktop app for shops and offices. Your POS or billing
system prints to DragonPrinter, and DragonPrinter prints the bill on the right
printer: a thermal receipt printer or any network printer, sharp and dark,
with no vendor drivers to install. It runs on Windows, macOS and Linux.

## Download

Get the installer for your computer from the download page or from
[Releases](../../releases/latest):

| Computer | File |
|---|---|
| Windows 10 / 11 | `DragonPrinter_x.y.z_x64-setup.exe` (or `.msi` for IT deployment) |
| macOS (Apple silicon and Intel) | `DragonPrinter_x.y.z_universal.dmg` |
| Linux | `.AppImage`, `.deb` or `.rpm` |

The installers are not code-signed yet, so the first start shows a warning:

- **macOS without the warning**: paste this in Terminal instead of using the
  `.dmg`. It installs DragonPrinter in Applications and opens it:

  ```sh
  curl -fsSL https://<your-download-site>/install-mac.sh | bash
  ```
- **Windows**: SmartScreen → **More info** → **Run anyway**.
- **macOS**: if it says *"DragonPrinter" Not Opened*, click **Done**, then
  **System Settings → Privacy & Security** → scroll down → **Open Anyway** →
  enter your password. Only needed once. (Or in Terminal:
  `xattr -dr com.apple.quarantine /Applications/DragonPrinter.app`.)
- **Linux**: `chmod +x DragonPrinter_*.AppImage`, or install the `.deb` / `.rpm`.

## Set up at the counter

1. Install DragonPrinter on the shop computer (on the same network as the printer).
2. Open a printer → **Auto print** → turn on **Virtual printers**
   (and the **Print service** if your POS sends bills through the API).
3. Print the first bill from the POS to **DragonPrinter Receipts**.
4. The **bell** shows the waiting job: pick the printer — it becomes the
   default. Every bill after that prints by itself.

If the default printer can't print (off, no paper), the bill waits under the
bell so you can send it to another printer. Turn on **Always ask before
printing** in Auto print to choose the printer for every bill.

## Connect your POS

**Option A — print like to any printer (no code).** Add the printer
**DragonPrinter Receipts** on the POS computer or tablet (it is announced on
the network; or add `ipp://<shop-computer-ip>:8631/ipp/receipt`) and print to it.

**Option B — HTTP API.** Send the bill as a PDF, JPEG or PNG:

```sh
curl -X POST "http://<shop-computer-ip>:5051/print?name=Bill%201042&copies=1" \
  -H "X-Api-Key: <api-key>" \
  -H "Content-Type: application/pdf" \
  --data-binary @bill.pdf
# → {"ok":true,"jobId":12,"pages":1} once printed
```

```js
await fetch("http://localhost:5051/print?name=Bill%201042", {
  method: "POST",
  headers: { "X-Api-Key": "<api-key>", "Content-Type": "application/pdf" },
  body: pdfBlob,
});
```

- The API key and address are on the **Auto print** screen.
- From another computer, turn on **Accept documents from other computers**.
- JSON is accepted too: `{"document": "<base64 PDF>", "name": "Bill 1042", "copies": 1}`.
- `GET /health` answers `{"ok": true}` when DragonPrinter is running.
- Requests must come from the shop network (the POS page in the shop's
  browser, or a POS app on a shop computer). For a POS anywhere else, use
  Option C.

**Option C — POS on another network (cloud relay).** For a cloud POS, another
office, or a printer behind another router. The POS sends the bill to the
DragonPrinter server; DragonPrinter at the printer's location collects it
(outgoing HTTPS only: no router, firewall or VPN setup) and prints it with the
same default-printer and bell flow.

```
POS (anywhere) ──► https://<your-site>/api/print ◄── DragonPrinter at the shop ──► printer
```

1. Open `https://<your-site>/admin.html`, add the location (e.g. "Main shop").
   It gets a **connection key** (`dp_…`) and a **POS key** (`pos_…`).
2. At that location: DragonPrinter → **Auto print** → **Connect a POS on
   another network** → paste the connection key → **Connect**.
3. The POS sends bills with the POS key:

```sh
curl -X POST "https://<your-site>/api/print?name=Bill%201042&copies=1" \
  -H "X-Api-Key: <POS key>" \
  -H "Content-Type: application/pdf" \
  --data-binary @bill.pdf
# → {"ok":true,"id":"…","state":"queued"}
# GET /api/status?id=… (same key) → queued | printing | printed | failed | canceled
```

JSON works too: `{"document": "<base64>", "name": "Bill 1042", "copies": 1}`.
Bills up to 700 KB. A bill waits up to 24 hours for DragonPrinter to collect it.

### Cloud relay: one-time server setup (Vercel)

1. Vercel project → **Storage** → **Create** → **Upstash for Redis** (free) →
   connect it to this project. This adds `KV_REST_API_URL` / `KV_REST_API_TOKEN`.
2. Vercel project → **Settings → Environment Variables** → add `ADMIN_KEY` with
   a long random secret (it signs you in to `/admin.html`).
3. **Settings → Build and Deployment → Root Directory**: leave it empty (the
   repository root), so the `api/` functions deploy next to the download page.
4. Redeploy. `https://<your-site>/api/health` shows `"storage": true, "admin": true`.

## Features

- **POS printing**: virtual printer and HTTP API, notification bell for jobs
  that need a printer, default printer chosen once, automatic printing after that
- **Receipt printers**: thermal printers (ESC/POS over the network, USB or
  serial), paper width, cut, cash drawer, trimming of blank space
- **Any network printer**: IPP printing with clear black text, copies, page
  ranges, pages per sheet, paper size, two-sided
- **Discovery** of printers and scanners on the network
- **Overview**: state, alerts, supply levels
- **Scanning** from the feeder in batches, to PDF or JPEG
- Light and dark theme

## Develop

```sh
npm install
npm run tauri dev      # run the app
npm test               # frontend tests
cd src-tauri && cargo test
```

Build an installer for the computer you are on: `npm run tauri build`
(written to `src-tauri/target/release/bundle/`).

## Release

```sh
npm version patch        # or minor / major; commits and tags vX.Y.Z
git push --follow-tags
```

Pushing the tag starts `.github/workflows/release.yml`, which builds the
Windows, macOS and Linux installers and publishes the release once all of
them succeed. The download page (`download-site/`, hosted on Vercel) always
links to the latest release.

## Layout

| Path | Purpose |
|---|---|
| `src/autoPrint.ts` | POS jobs: default printer, printing, jobs that wait for a choice |
| `src/views/PosJobs.tsx` | The bell's dialog: printer list and "make default" |
| `src/views/AutoPrint.tsx` | Auto print settings: POS printer, virtual printer, API |
| `src-tauri/src/service.rs` | HTTP print API |
| `src-tauri/src/ippserver.rs` | Virtual network printer (IPP / AirPrint) |
| `src-tauri/src/escpos.rs` | Thermal receipt printers |
| `src-tauri/src/ipp.rs` | Printing to network printers |
| `download-site/` | Download page; `admin.html` manages cloud locations |
| `api/` | Cloud relay (Vercel functions): `print`, `pull`, `done`, `status`, `locations`, `health` |
| `src/cloud.ts`, `src/views/CloudCard.tsx` | DragonPrinter's side of the cloud relay |

## License

[MIT](LICENSE) © 2026 DRAGONCODER. Based on an MIT-licensed project by Simone.
