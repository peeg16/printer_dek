// GET /api/latest — the newest DragonPrinter release, for the download page.
//
// The page used to ask GitHub's API from each visitor's browser, which GitHub
// limits to 60 requests an hour per internet connection: a busy shop (or an
// office behind one connection) then saw "Coming soon". Here Vercel asks
// GitHub and caches the answer for everyone, so visitors never hit that limit.
//
//   → {"ok": true, "repo": "owner/name", "path": "/download/" | "/dl/",
//      "tag": "v1.2.1", "published_at": "…", "assets": [{"name", "size"}]}
import { cors, endpoint, httpError } from "./_lib.js";

// Same order as the page: the public installers repo first, then the code repo.
const SOURCES = [
  { repo: "peeg16/dragonprinter-releases", path: "/download/" },
  { repo: "peeg16/printer_dek", path: "/dl/" },
];

const ver = (t) => (t || "").replace(/^v/, "").split(".").map((n) => parseInt(n, 10) || 0);
function newer(a, b) {
  const x = ver(a.tag_name);
  const y = ver(b.tag_name);
  for (let i = 0; i < Math.max(x.length, y.length); i++) {
    if ((x[i] || 0) !== (y[i] || 0)) return (y[i] || 0) - (x[i] || 0);
  }
  return 0;
}

export default endpoint(["GET"], async (_req, res) => {
  // Optional token (Vercel env GITHUB_TOKEN) raises GitHub's limit further.
  const headers = { Accept: "application/vnd.github+json", "User-Agent": "dragonprinter-download-page" };
  if (process.env.GITHUB_TOKEN) headers.Authorization = `Bearer ${process.env.GITHUB_TOKEN}`;

  for (const src of SOURCES) {
    const r = await fetch(`https://api.github.com/repos/${src.repo}/releases?per_page=20`, { headers }).catch(() => null);
    if (!r || !r.ok) continue;
    const list = (await r.json()).filter((x) => !x.draft && !x.prerelease).sort(newer);
    const latest = list[0];
    if (!latest) continue;
    cors(res);
    res.statusCode = 200;
    res.setHeader("Content-Type", "application/json");
    // Shared cache: one GitHub call every few minutes, whatever the traffic.
    res.setHeader("Cache-Control", "public, s-maxage=300, stale-while-revalidate=86400");
    return res.end(
      JSON.stringify({
        ok: true,
        repo: src.repo,
        path: src.path,
        tag: latest.tag_name,
        published_at: latest.published_at,
        assets: (latest.assets || []).map((a) => ({ name: a.name, size: a.size })),
      }),
    );
  }
  throw httpError(503, "no_release", "Couldn't read the releases from GitHub right now.");
});
