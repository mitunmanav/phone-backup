// Which files in docs/ Vercel puts live: the allow-list in docs/.vercelignore (gitignore lines,
// read top to bottom, "!" lets a file back in). Shared by check.mjs and serve.mjs.
import { readFileSync } from "node:fs";
import { join } from "node:path";

export const root = new URL("../../docs/", import.meta.url).pathname;
const rules = readFileSync(join(root, ".vercelignore"), "utf8").split("\n").map(l => l.trim()).filter(l => l && !l.startsWith("#"));
const glob = p => new RegExp("^" + p.replace(/[.+^${}()|[\]\\]/g, "\\$&").replace(/\*/g, "[^/]*") + "(/.*)?$");

// path is relative to docs/, like "guide.html" or "store/README.md".
export function live(path) {
  let shown = true;
  for (const r of rules) {
    const neg = r.startsWith("!");
    if (glob(neg ? r.slice(1) : r).test("/" + path)) shown = neg;
  }
  return shown;
}
