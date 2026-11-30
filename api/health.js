// GET /api/health — is the relay up, and is its database connected?
import { endpoint, redis, send } from "./_lib.js";

export default endpoint(["GET"], async (_req, res) => {
  let storage = false;
  let admin = Boolean(process.env.ADMIN_KEY);
  try {
    storage = (await redis("PING")) === "PONG";
  } catch {
    storage = false;
  }
  send(res, 200, { ok: true, app: "DragonPrinter relay", storage, admin });
});
