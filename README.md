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
  browser, or a POS app on a shop computer). A cloud server cannot reach it.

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
| `download-site/` | Download page |

## License

[MIT](LICENSE) © 2026 DRAGONCODER. Based on an MIT-licensed project by Simone.
