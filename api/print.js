// POST /api/print — a POS sends a bill to a location's printer.
//
//   POST /api/print?name=Bill%201042&copies=1      X-Api-Key: <location POS key>
//   body: the PDF / JPEG / PNG bytes, or JSON {"document": "<base64>", "name", "copies", "pages"}
//   → 202 {"ok": true, "id": "…", "state": "queued"}
//
// The bill waits here until DragonPrinter at that location collects it
// (within seconds when it is running). Follow it with GET /api/status?id=….
import { endpoint, header, httpError, JOB_TTL, locationForPos, MAX_DOC, newId, pipeline, readBody, send } from "./_lib.js";

const sniff = (b) =>
  b.subarray(0, 5).toString("latin1") === "%PDF-"
    ? "application/pdf"
    : b[0] === 0xff && b[1] === 0xd8
      ? "image/jpeg"
      : b.subarray(0, 8).equals(Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]))
        ? "image/png"
        : looksLikeHtml(b)
          ? "text/html"
          : null;

/** A receipt as HTML (what a web POS prints). */
function looksLikeHtml(b) {
  const head = b.subarray(0, 2048).toString("utf8").replace(/^\uFEFF/, "").trimStart().toLowerCase();
  return head.startsWith("<") && ["<!doctype html", "<html", "<body", "<div", "<table", "<style", "<p", "<img", "<svg"].some((t) => head.includes(t));
}

const int = (v, min, max) => {
  const n = Number.parseInt(v, 10);
  return Number.isFinite(n) ? Math.min(max, Math.max(min, n)) : null;
};

export default endpoint(["POST"], async (req, res) => {
  const loc = await locationForPos(req);
  const url = new URL(req.url, "http://relay");
  const q = url.searchParams;

  const raw = await readBody(req, Math.ceil(MAX_DOC * 1.4) + 4096);
  let doc;
  let opts = {};
  if (header(req, "content-type").includes("json")) {
    try {
      opts = JSON.parse(raw.toString("utf8"));
    } catch {
      throw httpError(400, "bad_json", "The body is not valid JSON.");
    }
    if (typeof opts.document !== "string") throw httpError(400, "no_document", 'Put the base64 document in "document".');
    doc = Buffer.from(opts.document.replace(/^data:[^,]*,/, ""), "base64");
  } else {
    doc = raw;
  }
  if (!doc.length) throw httpError(400, "no_document", "The request has no document.");
  if (doc.length > MAX_DOC) throw httpError(413, "too_large", `The document is larger than ${Math.round(MAX_DOC / 1024)} KB.`);
  const mime = sniff(doc);
  if (!mime) throw httpError(415, "unsupported", "Send a PDF, JPEG, PNG or HTML document.");

  const id = newId();
  const job = {
    id,
    name: String(opts.name ?? q.get("name") ?? "POS bill").slice(0, 200) || "POS bill",
    copies: int(opts.copies ?? q.get("copies"), 1, 99),
    pages: (opts.pages ?? q.get("pages")) || null,
    queue: (opts.queue ?? q.get("queue")) || "receipts",
    mime,
    from: String(header(req, "x-forwarded-for").split(",")[0] || "cloud").trim() || "cloud",
    // HTML: the site its images and styles come from (base=, else the page's Origin).
    base: /^https?:\/\//.test(String(opts.base ?? q.get("base") ?? header(req, "origin") ?? "")) ? String(opts.base ?? q.get("base") ?? header(req, "origin")) : null,
    at: Date.now(),
    document: doc.toString("base64"),
  };
  await pipeline([
    ["SET", `job:${id}`, JSON.stringify(job), "EX", JOB_TTL],
    ["SET", `status:${id}`, JSON.stringify({ state: "queued", loc, at: job.at }), "EX", JOB_TTL],
    ["LPUSH", `q:${loc}`, id],
  ]);
  send(res, 202, { ok: true, id, state: "queued" });
});
