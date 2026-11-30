// GET /api/status?id=… — a POS checks on a bill it sent.
//
//   GET /api/status?id=<id>     X-Api-Key: <location POS key>
//   → {"ok": true, "id", "state": "queued" | "printing" | "printed" | "failed" | "canceled", "pages", "message", "at"}
import { endpoint, httpError, locationForPos, redis, send } from "./_lib.js";

export default endpoint(["GET"], async (req, res) => {
  const loc = await locationForPos(req);
  const id = new URL(req.url, "http://relay").searchParams.get("id") || "";
  if (!/^[0-9a-f]{8,64}$/.test(id)) throw httpError(400, "bad_id", "Add ?id=<the id /api/print returned>.");
  const status = JSON.parse((await redis("GET", `status:${id}`)) || "null");
  // Unknown, expired, or another location's bill: the same answer.
  if (!status || (status.loc && status.loc !== loc)) throw httpError(404, "not_found", "No such bill (or it is older than 7 days).");
  const { loc: _loc, ...rest } = status;
  send(res, 200, { ok: true, id, ...rest });
});
