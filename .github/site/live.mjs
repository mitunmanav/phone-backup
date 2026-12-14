// Which files in docs/ Vercel puts live, worked out with the same gitignore library Vercel uses on
// docs/.vercelignore. Vercel may read that file from docs/ or from the top of the repo, so each
// path is tested both ways and is live only if both keep it. Shared by check.mjs and serve.mjs.
// Needs its package: npm ci --prefix .github/site
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import ignore from "ignore";

// fileURLToPath, not the URL's pathname, which on Windows is "/C:/..." and names no file.
export const root = fileURLToPath(new URL("../../docs/", import.meta.url));
const rules = ignore().add(readFileSync(join(root, ".vercelignore"), "utf8"));

// path is relative to docs/, like "guide.html" or "store/README.md".
export const live = path => !rules.ignores(path) && !rules.ignores("docs/" + path);
// True where the two readings disagree, which means the rules depend on where they are read from.
export const unsure = path => rules.ignores(path) !== rules.ignores("docs/" + path);
