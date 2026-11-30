// /api/locations — create, list and delete locations (admin only).
//
//   GET    /api/locations              X-Admin-Key: <ADMIN_KEY>   → {"ok", "locations": [...]}
//   POST   /api/locations {"name"}     X-Admin-Key                → the new location with its two keys
//   DELETE /api/locations?id=<id>      X-Admin-Key                → {"ok": true}
//
// Each location has two keys: the POS key (for the POS to send bills) and the
// connection key (pasted into DragonPrinter at that location).
import { endpoint, httpError, newId, pipeline, readBody, redis, requireAdmin, send } from "./_lib.js";

async function list() {
  const ids = (await redis("SMEMBERS", "locs")) || [];
  if (!ids.length) return [];
  const rows = await pipeline(ids.flatMap((id) => [["GET", `loc:${id}`], ["GET", `seen:${id}`], ["LLEN", `q:${id}`]]));
  const out = [];
  ids.forEach((id, i) => {
    const loc = rows[i * 3] ? JSON.parse(rows[i * 3]) : null;
    if (!loc) return;
    out.push({ ...loc, lastSeen: rows[i * 3 + 1] ? Number(rows[i * 3 + 1]) : null, waiting: Number(rows[i * 3 + 2] || 0) });
  });
  return out.sort((a, b) => a.name.localeCompare(b.name));
}

export default endpoint(["GET", "POST", "DELETE"], async (req, res) => {
  requireAdmin(req);

  if (req.method === "GET") return send(res, 200, { ok: true, locations: await list() });

  if (req.method === "POST") {
    let body;
    try {
      body = JSON.parse((await readBody(req, 8 * 1024)).toString("utf8") || "{}");
    } catch {
      throw httpError(400, "bad_json", "The body is not valid JSON.");
    }
    const name = String(body.name || "").trim().slice(0, 80);
    if (!name) throw httpError(400, "no_name", "Give the location a name.");
    const loc = { id: newId(6), name, posKey: `pos_${newId(16)}`, agentKey: `dp_${newId(16)}`, created: Date.now() };
    await pipeline([
      ["SET", `loc:${loc.id}`, JSON.stringify(loc)],
      ["SET", `poskey:${loc.posKey}`, loc.id],
      ["SET", `agentkey:${loc.agentKey}`, loc.id],
      ["SADD", "locs", loc.id],
    ]);
    return send(res, 201, { ok: true, location: loc });
  }

  // DELETE
  const id = new URL(req.url, "http://relay").searchParams.get("id") || "";
  const loc = JSON.parse((await redis("GET", `loc:${id}`)) || "null");
  if (!loc) throw httpError(404, "not_found", "No such location.");
  await pipeline([
    ["DEL", `loc:${id}`, `poskey:${loc.posKey}`, `agentkey:${loc.agentKey}`, `q:${id}`, `proc:${id}`, `seen:${id}`],
    ["SREM", "locs", id],
  ]);
  send(res, 200, { ok: true });
});
