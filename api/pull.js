// GET /api/pull — DragonPrinter at a location collects its waiting bills.
//
//   GET /api/pull        X-Agent-Key: <location connection key>
//   → {"ok": true, "location": {"id", "name"}, "jobs": [{id, name, copies, pages, queue, mime, from, document}]}
//
// Jobs handed out move to the location's "in progress" list until DragonPrinter
// reports them with POST /api/done; one not reported within a few minutes
// (DragonPrinter closed mid-job) is handed out again.
import { endpoint, locationForAgent, pipeline, RECLAIM_MS, redis, send } from "./_lib.js";

const BATCH = 5;

export default endpoint(["GET"], async (req, res) => {
  const loc = await locationForAgent(req);
  const now = Date.now();
  await redis("SET", `seen:${loc.id}`, String(now), "EX", 30 * 24 * 3600);
  // ?peek=1: only check the key (DragonPrinter's "Connect" button), hand nothing out.
  if (new URL(req.url, "http://relay").searchParams.get("peek")) {
    return send(res, 200, { ok: true, location: { id: loc.id, name: loc.name }, jobs: [] });
  }

  const jobs = [];
  const update = [];

  // Handed out earlier but never reported: hand out again.
  const inProgress = (await redis("LRANGE", `proc:${loc.id}`, 0, -1)) || [];
  if (inProgress.length) {
    const stored = await pipeline(inProgress.map((id) => ["GET", `job:${id}`]));
    inProgress.forEach((id, i) => {
      const job = stored[i] ? JSON.parse(stored[i]) : null;
      if (!job) return void update.push(["LREM", `proc:${loc.id}`, 0, id]); // expired
      if (now - (job.claimed || 0) >= RECLAIM_MS && jobs.length < BATCH) {
        job.claimed = now;
        jobs.push(job);
        update.push(["SET", `job:${id}`, JSON.stringify(job), "KEEPTTL"]);
      }
    });
  }

  // New ones, oldest first.
  const room = BATCH - jobs.length;
  if (room > 0) {
    const ids = (await redis("RPOP", `q:${loc.id}`, room)) || [];
    if (ids.length) {
      const stored = await pipeline(ids.map((id) => ["GET", `job:${id}`]));
      ids.forEach((id, i) => {
        const job = stored[i] ? JSON.parse(stored[i]) : null;
        if (!job) return; // expired while waiting
        job.claimed = now;
        jobs.push(job);
        update.push(
          ["SET", `job:${id}`, JSON.stringify(job), "KEEPTTL"],
          ["LPUSH", `proc:${loc.id}`, id],
          ["SET", `status:${id}`, JSON.stringify({ state: "printing", loc: loc.id, at: now }), "KEEPTTL"],
        );
      });
    }
  }
  if (update.length) await pipeline(update);

  send(res, 200, {
    ok: true,
    location: { id: loc.id, name: loc.name },
    jobs: jobs.map(({ claimed, ...j }) => j),
  });
});
