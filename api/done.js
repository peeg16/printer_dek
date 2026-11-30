// POST /api/done — DragonPrinter reports how a bill went.
//
//   POST /api/done     X-Agent-Key: <location connection key>
//   body: {"id": "…", "ok": true, "pages": 1, "message": null}
//   → {"ok": true}
import { endpoint, httpError, locationForAgent, pipeline, readBody, send, STATUS_TTL } from "./_lib.js";

export default endpoint(["POST"], async (req, res) => {
  const loc = await locationForAgent(req);
  let body;
  try {
    body = JSON.parse((await readBody(req, 16 * 1024)).toString("utf8") || "{}");
  } catch {
    throw httpError(400, "bad_json", "The body is not valid JSON.");
  }
  const id = String(body.id || "");
  if (!/^[0-9a-f]{8,64}$/.test(id)) throw httpError(400, "bad_id", "Missing job id.");
  const message = body.message == null ? null : String(body.message).slice(0, 500);
  const state = body.ok ? "printed" : /cancel/i.test(message || "") ? "canceled" : "failed";
  const status = { state, loc: loc.id, at: Date.now(), pages: body.pages ?? null, message };
  await pipeline([
    ["LREM", `proc:${loc.id}`, 0, id],
    ["DEL", `job:${id}`],
    ["SET", `status:${id}`, JSON.stringify(status), "EX", STATUS_TTL],
  ]);
  send(res, 200, { ok: true });
});
