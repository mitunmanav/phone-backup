// Runs Lighthouse on every page of the site served by serve.mjs and fails if a page scores under
// the bar: speed, accessibility, good practice and search all at 95 or more out of 100.
// Needs its packages (npm ci --prefix .github/site), Chrome (CHROME_PATH) and the site running:
// node .github/site/serve.mjs &
// Run: node .github/site/lighthouse.mjs [base-url]   Reports go to site-report/, three per page.
import { execFileSync } from "node:child_process";
import { readFileSync, readdirSync, mkdirSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { root } from "./live.mjs";

const base = process.argv[2] ?? "http://127.0.0.1:4173";
// Lighthouse as installed from the lock file, run by this same node: the same on Windows and Linux.
const LIGHTHOUSE = fileURLToPath(new URL("node_modules/lighthouse/cli/index.js", import.meta.url));
const BAR = { performance: 95, accessibility: 95, "best-practices": 95, seo: 95 };
// Which slice of the pages this run checks: SHARD out of SHARDS (both 1 locally: every page).
const shard = Number(process.env.SHARD ?? 1);
const shards = Number(process.env.SHARDS ?? 1);
if (!Number.isInteger(shard) || !Number.isInteger(shards) || shards < 1 || shard < 1 || shard > shards) {
  throw new Error(`Bad SHARD/SHARDS: ${process.env.SHARD}/${process.env.SHARDS}`);
}
const out = "site-report";
mkdirSync(out, { recursive: true });

// Each page as it is served: "index.html" is "/", "guide.html" is "/guide". 404 is checked as itself.
const pages = readdirSync(root).filter(f => f.endsWith(".html")).sort()
  .map(f => f === "index.html" ? "/" : "/" + f.replace(/\.html$/, ""))
  .filter((_, i) => i % shards === shard - 1);

const failed = [];
for (const page of pages) {
  const name = page === "/" ? "home" : page.slice(1);
  // Speed scores move a few points from run to run on a shared machine, so each page runs three
  // times and the middle run by speed counts, as Lighthouse's own CI tool does.
  const runs = [1, 2, 3].map(n => {
    // Chrome now and then fails to record a page load (NO_NAVSTART) on a shared machine: that
    // run is tried again, up to three times, since it says nothing about the page.
    for (let attempt = 1; ; attempt++) {
      try {
        execFileSync(process.execPath, [LIGHTHOUSE, base + page,
          "--quiet", "--output=json", "--output=html", `--output-path=${join(out, `${name}-${n}`)}`,
          "--only-categories=" + Object.keys(BAR).join(","),
          "--chrome-flags=--headless=new --no-sandbox"], { stdio: "inherit" });
        break;
      } catch (e) {
        if (attempt === 3) throw e;
        console.log(`${page}: run ${n} did not finish, trying again`);
      }
    }
    return JSON.parse(readFileSync(join(out, `${name}-${n}.report.json`), "utf8"));
  });
  const report = runs.sort((a, b) => a.categories.performance.score - b.categories.performance.score)[1];
  const line = Object.keys(BAR).map(k => {
    const score = Math.round(report.categories[k].score * 100);
    // The 404 page is meant to answer 404, which Lighthouse's search check counts against it.
    if (score < BAR[k] && !(page === "/404" && k === "seo")) failed.push(`${page} ${k} ${score} (needs ${BAR[k]})`);
    return `${k} ${score}`;
  }).join(", ");
  console.log(`${page}: ${line}`);
  // Where points were lost, so a score under 100 can be fixed without opening the report.
  for (const k of Object.keys(BAR)) {
    for (const ref of report.categories[k].auditRefs) {
      const audit = report.audits[ref.id];
      if (!ref.weight || audit.score === null || audit.score >= 1) continue;
      const where = (audit.details?.items ?? []).slice(0, 3).map(i => i.node ? `${i.node.selector} ${i.node.explanation ?? ""}`.replace(/\s+/g, " ") : i.url ?? "").filter(Boolean);
      console.log(`  ${k}: ${audit.title}${audit.displayValue ? ` (${audit.displayValue})` : ""}${where.length ? "\n    " + where.join("\n    ") : ""}`);
    }
  }
}

if (failed.length) {
  console.log("\nUnder the bar:\n" + failed.join("\n") + `\nOpen the matching report in ${out}/ to see why.`);
  process.exit(1);
}
console.log("\nEvery page is at or over the bar.");
