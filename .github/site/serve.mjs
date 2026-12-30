// Serves docs/ the way Vercel does, for the site check: "/guide" is guide.html, unknown pages get
// 404.html, and every answer carries the headers from docs/vercel.json (so the security policy is
// tested too). Files that .vercelignore keeps off are not served. Only this computer can reach it.
// Needs its packages (live.mjs reads .vercelignore with one): npm ci --prefix .github/site
// Run: node .github/site/serve.mjs [port]   (default 4173)
import { createServer } from "node:http";
import { readFileSync, existsSync, statSync } from "node:fs";
import { join, extname, normalize, relative } from "node:path";
import { root, live } from "./live.mjs";

const port = Number(process.argv[2] ?? 4173);
const config = JSON.parse(readFileSync(join(root, "vercel.json"), "utf8"));
const types = {
  ".html": "text/html; charset=utf-8", ".css": "text/css; charset=utf-8", ".js": "text/javascript; charset=utf-8",
  ".svg": "image/svg+xml", ".png": "image/png", ".webp": "image/webp", ".ico": "image/x-icon",
  ".woff2": "font/woff2", ".txt": "text/plain; charset=utf-8", ".xml": "application/xml; charset=utf-8",
  ".mp4": "video/mp4", ".gif": "image/gif",
};
// vercel.json "source" patterns: this site only uses ones that read the same as a regular expression.
const pattern = s => new RegExp("^" + s + "$");

function find(path) {
  if (/^\/?vercel\.json$/.test(path)) return; // Vercel reads it, never serves it.
  const clean = normalize(decodeURIComponent(path)).replace(/^(\.\.[/\\])+/, "");
  for (const f of [clean, clean + ".html", join(clean, "index.html")]) {
    const p = join(root, f);
    if (p.startsWith(root) && existsSync(p) && statSync(p).isFile() && live(relative(root, p).split("\\").join("/"))) return p;
  }
}

createServer((req, res) => {
  const url = new URL(req.url, "http://x");
  const path = url.pathname;
  for (const h of config.headers ?? []) {
    if (pattern(h.source).test(path)) for (const { key, value } of h.headers) res.setHeader(key, value);
  }
  // cleanUrls: "/guide.html" moves to "/guide", and "/index.html" or "/index" to "/" or its folder.
  // "/myindex.html" keeps its name.
  const clean = path.replace(/(^|\/)index(?:\.html)?$/, "$1");
  if (clean !== path) {
    res.writeHead(308, { Location: clean + url.search });
    return res.end();
  }
  if (path.endsWith(".html")) {
    res.writeHead(308, { Location: path.slice(0, -5) + url.search });
    return res.end();
  }
  const file = find(path);
  const status = file ? 200 : 404;
  const body = readFileSync(file ?? join(root, "404.html"));
  const type = types[file ? extname(file) : ".html"] ?? "application/octet-stream";
  // A browser asks for part of a film when you jump in it; without an answer it cannot jump.
  const range = req.headers.range;
  const single = /^bytes=(\d+)-(\d*)$/.exec(range ?? "");
  const suffix = /^bytes=-(\d+)$/.exec(range ?? "");
  if (file && single) {
    const from = Number(single[1]);
    const bounded = single[2] !== "";
    const to = bounded ? Number(single[2]) : Infinity;
    if (bounded && from > to) {
      // Inverted range: ignored, so the whole file is served below.
    } else if (from >= body.length) {
      res.writeHead(416, { "Content-Type": type, "Content-Range": `bytes */${body.length}` });
      return res.end();
    } else {
      const end = Math.min(to, body.length - 1);
      res.writeHead(206, { "Content-Type": type, "Accept-Ranges": "bytes", "Content-Range": `bytes ${from}-${end}/${body.length}` });
      return res.end(body.subarray(from, end + 1));
    }
  } else if (file && suffix) {
    const n = Number(suffix[1]);
    if (n > 0 && body.length > 0) {
      const from = Math.max(0, body.length - n);
      res.writeHead(206, { "Content-Type": type, "Accept-Ranges": "bytes", "Content-Range": `bytes ${from}-${body.length - 1}/${body.length}` });
      return res.end(body.subarray(from));
    }
    res.writeHead(416, { "Content-Type": type, "Content-Range": `bytes */${body.length}` });
    return res.end();
  }
  res.writeHead(status, { "Content-Type": type });
  res.end(body);
}).listen(port, "127.0.0.1", () => console.log(`Serving docs/ on http://127.0.0.1:${port}`));
