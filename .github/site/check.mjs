// Checks the website in docs/ without a browser: every link and picture inside the site points at
// a file that goes live, every #part exists on its page, nothing is loaded from another site, the
// words are easy to read, and every place the app's name appears is listed (for a rename).
// It also checks what Vercel will put live, so a change to docs/.vercelignore can never leave the
// site empty again. Run: npm ci --prefix .github/site, then node .github/site/check.mjs.
// Exit code 1 lists what to fix.
import { readFileSync, readdirSync, statSync } from "node:fs";
import { join, relative, posix } from "node:path";
import { root, live, unsure } from "./live.mjs";

const NAME = "Phone Backup";
// Flesch reading ease: 100 is very easy, 60 plain English. Pages below this fail.
const MIN_EASE = Number(process.env.MIN_EASE ?? 60);
const problems = [];
const fail = (page, msg) => problems.push(`${page}: ${msg}`);


const files = [];
(function walk(dir) {
  for (const f of readdirSync(dir)) {
    const p = join(dir, f);
    statSync(p).isDirectory() ? walk(p) : files.push(relative(root, p).split("\\").join("/"));
  }
})(root);
const pages = files.filter(f => f.endsWith(".html"));
const htmls = Object.fromEntries(pages.map(p => [p, readFileSync(join(root, p), "utf8")]));
const ids = Object.fromEntries(pages.map(p => [p, new Set([...htmls[p].matchAll(/\sid="([^"]+)"/g)].map(m => m[1]))]));

// A link as the site serves it (cleanUrls): "guide" is guide.html, "./" is index.html.
function target(from, href) {
  const path = href.split(/[?#]/)[0];
  if (!path) return from;
  const resolved = path.startsWith("/")
    ? posix.normalize(path.slice(1))
    : posix.normalize(posix.join(posix.dirname(from), path));
  let p = resolved.replace(/^\.\/?/, "");
  if (p === "" || p === "." || p.endsWith("/")) p = posix.join(p, "index.html");
  if (!posix.extname(p)) p += ".html";
  return p;
}

// What goes live: the site's own files, never the repo's notes and scripts, the same either way
// Vercel reads docs/.vercelignore.
for (const f of files) {
  if (unsure(f)) fail(f, "docs/.vercelignore keeps it on or off depending on where Vercel reads it from");
  if (/\.(md|sh|py)$/.test(f) && live(f)) fail(f, "is a note or script but docs/.vercelignore puts it live");
}
for (const f of ["vercel.json", "index.html", "404.html", "site.css", "theme.js", "robots.txt", "sitemap.xml"]) {
  if (!files.includes(f)) fail(f, "is missing from docs/");
  if (!live(f)) fail(f, "must go live but docs/.vercelignore keeps it off");
}
console.log(`Going live: ${files.filter(live).length} of ${files.length} files in docs/.`);

const names = [];
for (const page of pages) {
  const html = htmls[page];
  if (!live(page)) fail(page, "is a page but docs/.vercelignore keeps it off the site");
  for (const [, attr, url] of html.matchAll(/\s(href|src|srcset|content)="([^"]+)"/g)) {
    for (const u of attr === "srcset" ? url.split(",").map(s => s.trim().split(/\s+/)[0]) : [url]) {
      if (attr === "content" && !/^(\/|https:\/\/phonebackup\.)/.test(u)) continue;
      if (/^(mailto:|ms-windows-store:|data:)/.test(u)) continue;
      if (/^(?:https?:)?\/\//.test(u)) {
        if (/^https:\/\/phonebackup\.oddlybuilt\.in\//.test(u)) {
          const p = target("index.html", u.replace(/^https:\/\/phonebackup\.oddlybuilt\.in/, ""));
          if (!files.includes(p)) {
            fail(page, `${u} has no file ${p}`);
          } else {
            if (!live(p)) fail(page, `${u} is kept off the site by docs/.vercelignore`);
            const hash = u.split("#")[1];
            if (hash && p.endsWith(".html") && !ids[p]?.has(hash)) fail(page, `${p} has no part with id "${hash}"`);
          }
        } else if (attr !== "href") fail(page, `loads ${u} from another site; keep every file on this site`);
        continue;
      }
      if (u.startsWith("#")) {
        if (u.length > 1 && !ids[page].has(u.slice(1))) fail(page, `no part with id "${u.slice(1)}" for ${u}`);
        continue;
      }
      const p = target(page, u);
      if (!files.includes(p)) { fail(page, `${u} points at ${p}, which does not exist`); continue; }
      if (!live(p)) fail(page, `${u} is kept off the site by docs/.vercelignore`);
      const hash = u.split("#")[1];
      if (hash && p.endsWith(".html") && !ids[p]?.has(hash)) fail(page, `${p} has no part with id "${hash}"`);
    }
  }
  if (/<script(?![^>]*\bsrc=)(?![^>]*application\/ld\+json)[^>]*>/.test(html)) fail(page, "has an inline script; the security policy blocks it, so move it to a .js file");
  // Double-quoted script sources are checked above; catch the other attribute boundaries here.
  if (/<script[^>]*(?:["'/]src|\ssrc(?!="))\s*=\s*['"]?(?:https?:|\/\/)/i.test(html)) fail(page, "loads a script from another site");

  // Reading ease of the words a visitor reads in the page's main part.
  const main = (html.match(/<main[\s\S]*<\/main>/) || [""])[0]
    .replace(/<(pre|code|script|style|svg)[\s\S]*?<\/\1>/g, " ")
    .replace(/<\/(p|h1|h2|h3|li|dt|dd|th|td|figcaption|summary|div)>/g, ". ")
    .replace(/<[^>]+>/g, " ").replace(/&nbsp;/g, " ").replace(/&[a-z]+;/g, "").replace(/\s+/g, " ");
  const sentences = main.split(/[.!?:]+\s/).map(s => s.trim()).filter(s => /[a-z]/i.test(s));
  const words = main.match(/[A-Za-z][A-Za-z'-]*/g) || [];
  const syl = w => Math.max(1, (w.toLowerCase().replace(/e\b/, "").match(/[aeiouy]+/g) || []).length);
  if (words.length > 50) {
    const ease = 206.835 - 1.015 * (words.length / sentences.length) - 84.6 * (words.reduce((n, w) => n + syl(w), 0) / words.length);
    const long = sentences.filter(s => s.split(" ").length > 25);
    console.log(`${page}: reading ease ${ease.toFixed(0)}, ${words.length} words, ${long.length} sentences over 25 words`);
    if (ease < MIN_EASE) fail(page, `reading ease ${ease.toFixed(0)} is below ${MIN_EASE}; use shorter sentences and words`);
    for (const s of long) console.log(`  long: ${s.slice(0, 120)}...`);
  }
  const n = html.split(NAME).length - 1;
  if (n) names.push(`${page} ${n}`);
}

for (const f of files.filter(f => /\.(css|js)$/.test(f) && live(f))) {
  const text = readFileSync(join(root, f), "utf8");
  for (const [, u] of text.matchAll(/url\(["']?(https?:[^"')]+)/g)) fail(f, `loads ${u} from another site`);
}

console.log(`\nWhere "${NAME}" appears (for a rename): ${names.join(", ")}`);
if (problems.length) {
  console.log(`\n${problems.length} problem(s):\n` + problems.map(p => "- " + p).join("\n"));
  process.exit(1);
}
console.log("\nThe site check passed.");
