// Shared helpers for the DragonPrinter cloud relay (Vercel functions).
//
// The relay lets a POS anywhere send a bill to a location's printer: the POS
// posts the bill here with the location's POS key; DragonPrinter at that
// location (on the printer's network) collects it with its agent key, prints
// it and reports back. Files starting with "_" are not endpoints.
//
// Storage: Upstash Redis over its REST API (no packages needed). Vercel's
// Upstash integration sets KV_REST_API_URL / KV_REST_API_TOKEN (older ones:
// UPSTASH_REDIS_REST_URL / UPSTASH_REDIS_REST_TOKEN).
//
// Keys:
//   loc:<id>            JSON {id, name, posKey, agentKey, created}
//   locs                set of location ids
//   poskey:<key>        location id      agentkey:<key>  location id
//   q:<loc>             list of waiting job ids (LPUSH in, RPOP out)
//   proc:<loc>          list of job ids handed to the agent, not done yet
//   job:<id>            JSON job (document as base64), expires after 1 day
//   status:<id>         JSON {state, message, pages, at}, expires after 7 days
//   seen:<loc>          last time the location's DragonPrinter checked in

import crypto from "node:crypto";

export const JOB_TTL = 24 * 3600;
export const STATUS_TTL = 7 * 24 * 3600;
/**
 * A job handed out but not reported within this time is handed out again
 * (DragonPrinter was closed mid-job). Longer than DragonPrinter's own wait
 * for a bill under the bell (10 minutes), so a waiting bill is never sent twice.
 */
export const RECLAIM_MS = 12 * 60 * 1000;
/** Largest document accepted (bills are small; keeps Redis requests under 1 MB). */
export const MAX_DOC = 700 * 1024;

function redisConfig() {
  const url = process.env.KV_REST_API_URL || process.env.UPSTASH_REDIS_REST_URL;
  const token = process.env.KV_REST_API_TOKEN || process.env.UPSTASH_REDIS_REST_TOKEN;
  if (!url || !token) throw httpError(503, "storage_not_configured", "The relay has no database yet: add Upstash Redis to the Vercel project.");
  return { url: url.replace(/\/$/, ""), token };
}

/** One Redis command, e.g. redis("GET", "loc:abc"). */
export async function redis(...command) {
  const { url, token } = redisConfig();
  const r = await fetch(url, {
    method: "POST",
    headers: { Authorization: `Bearer ${token}`, "Content-Type": "application/json" },
    body: JSON.stringify(command.map(String)),
  });
  const out = await r.json().catch(() => ({}));
  if (!r.ok || out.error) throw httpError(502, "storage_error", out.error || `storage answered ${r.status}`);
  return out.result;
}

/** Several commands in one round trip; returns their results in order. */
export async function pipeline(commands) {
  if (!commands.length) return [];
  const { url, token } = redisConfig();
  const r = await fetch(`${url}/pipeline`, {
    method: "POST",
    headers: { Authorization: `Bearer ${token}`, "Content-Type": "application/json" },
    body: JSON.stringify(commands.map((c) => c.map(String))),
  });
  const out = await r.json().catch(() => []);
  if (!r.ok || !Array.isArray(out)) throw httpError(502, "storage_error", `storage answered ${r.status}`);
  return out.map((x) => {
    if (x.error) throw httpError(502, "storage_error", x.error);
    return x.result;
  });
}

export const newId = (bytes = 12) => crypto.randomBytes(bytes).toString("hex");

export function httpError(status, code, message) {
  const e = new Error(message);
  e.status = status;
  e.code = code;
  return e;
}

/** Browsers (a web POS, the admin page, DragonPrinter's window) may call the relay. */
export function cors(res) {
  res.setHeader("Access-Control-Allow-Origin", "*");
  res.setHeader("Access-Control-Allow-Methods", "GET, POST, DELETE, OPTIONS");
  res.setHeader("Access-Control-Allow-Headers", "Content-Type, X-Api-Key, X-Agent-Key, X-Admin-Key, Authorization");
  res.setHeader("Access-Control-Max-Age", "86400");
}

export function send(res, status, body) {
  res.statusCode = status;
  res.setHeader("Content-Type", "application/json");
  res.setHeader("Cache-Control", "no-store");
  res.end(JSON.stringify(body));
}

/** Wraps a handler: CORS, OPTIONS, allowed methods, errors as JSON. */
export function endpoint(methods, handler) {
  return async (req, res) => {
    cors(res);
    if (req.method === "OPTIONS") return send(res, 204, {});
    if (!methods.includes(req.method)) return send(res, 405, { ok: false, error: "method_not_allowed" });
    try {
      await handler(req, res);
    } catch (e) {
      const status = e.status || 500;
      if (status >= 500) console.error(e);
      send(res, status, { ok: false, error: e.code || "server_error", message: e.message });
    }
  };
}

/**
 * The raw request body, read from the stream. `req.body` (Vercel's parsed
 * body) is never touched, so PDF/JPEG/PNG bytes arrive unchanged.
 */
export async function readBody(req, limit) {
  const chunks = [];
  let size = 0;
  for await (const c of req) {
    size += c.length;
    if (size > limit) throw httpError(413, "too_large", `The document is larger than ${Math.round(limit / 1024)} KB.`);
    chunks.push(c);
  }
  return Buffer.concat(chunks);
}

export function header(req, name) {
  const v = req.headers[name.toLowerCase()];
  return Array.isArray(v) ? v[0] : v || "";
}

function bearer(req) {
  const a = header(req, "authorization");
  return a.toLowerCase().startsWith("bearer ") ? a.slice(7).trim() : "";
}

/** Constant-time string comparison. */
export function same(a, b) {
  const x = Buffer.from(String(a));
  const y = Buffer.from(String(b));
  return x.length === y.length && crypto.timingSafeEqual(x, y);
}

/** The location a POS key (X-Api-Key or Bearer) belongs to. */
export async function locationForPos(req) {
  const key = header(req, "x-api-key") || bearer(req);
  if (!key) throw httpError(401, "missing_key", "Send the location's POS key in X-Api-Key.");
  const id = await redis("GET", `poskey:${key}`);
  if (!id) throw httpError(401, "bad_key", "Unknown POS key.");
  return id;
}

/** The location an agent key (X-Agent-Key) belongs to, as a full record. */
export async function locationForAgent(req) {
  const key = header(req, "x-agent-key") || bearer(req);
  if (!key) throw httpError(401, "missing_key", "Send the location's connection key in X-Agent-Key.");
  const id = await redis("GET", `agentkey:${key}`);
  if (!id) throw httpError(401, "bad_key", "Unknown connection key.");
  const loc = JSON.parse((await redis("GET", `loc:${id}`)) || "null");
  if (!loc) throw httpError(401, "bad_key", "This location was deleted.");
  return loc;
}

/** Admin calls need ADMIN_KEY (set in the Vercel project's environment variables). */
export function requireAdmin(req) {
  const want = process.env.ADMIN_KEY;
  if (!want) throw httpError(503, "admin_not_configured", "Set ADMIN_KEY in the Vercel project's environment variables.");
  const got = header(req, "x-admin-key") || bearer(req);
  if (!got || !same(got, want)) throw httpError(401, "bad_admin_key", "Wrong admin key.");
}

export async function setStatus(id, state, extra = {}) {
  await redis("SET", `status:${id}`, JSON.stringify({ state, at: Date.now(), ...extra }), "EX", STATUS_TTL);
}
