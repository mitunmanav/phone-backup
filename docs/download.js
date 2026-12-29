// Reads the newest release from GitHub so the button fetches the current file. The answer is kept
// for an hour, so a visitor does not use up GitHub's limit of 60 asks an hour. Without it the
// button still works: it opens the releases page.
(async () => {
  const $ = id => document.getElementById(id);
  const box = $("release");
  if (!box) return;
  // Marked busy only when the page can hear GitHub's answer; without scripts the placeholders stay readable.
  box.setAttribute("aria-busy", "true");
  const key = "release", hour = 3600e3;
  // Only links into this project's own releases are put on the page.
  const ours = url => typeof url === "string" && url.startsWith("https://github.com/mitunmanav/phone-backup/releases/");
  // A release the page can show: a tag, and a list of files that may be empty.
  const usable = r => r && typeof r.tag_name === "string" && ours(r.html_url) && Array.isArray(r.assets);
  let rel = null;
  try {
    const kept = JSON.parse(localStorage.getItem(key) || "null");
    if (kept && Date.now() - kept.at < hour && usable(kept.rel)) rel = kept.rel;
  } catch {}
  if (!rel) {
    try {
      const r = await fetch("https://api.github.com/repos/mitunmanav/phone-backup/releases/latest");
      if (r.ok) {
        const all = await r.json();
        if (usable(all)) {
          // Keep only what the page shows.
          rel = { tag_name: all.tag_name, published_at: all.published_at, html_url: all.html_url,
                  assets: all.assets.map(a => ({ name: a.name, size: a.size, browser_download_url: a.browser_download_url })) };
          try { localStorage.setItem(key, JSON.stringify({ at: Date.now(), rel })); } catch {}
        }
      }
    } catch {}
  }
  if (rel) {
    const file = test => rel.assets.find(a => a && typeof a.name === "string" && test(a.name) && ours(a.browser_download_url));
    const exe = file(name => name.endsWith(".exe"));
    const sums = file(name => name === "SHA256SUMS.txt");
    // A value GitHub left out keeps the page's own text, never "Invalid Date" or "NaN MB".
    if (typeof rel.tag_name === "string") $("version").textContent = rel.tag_name.replace(/^v/, "");
    if (typeof rel.published_at === "string" && rel.published_at.length > 0) {
      const date = new Date(rel.published_at);
      if (!isNaN(date)) $("date").textContent = date.toLocaleDateString(undefined, { day: "numeric", month: "long", year: "numeric" });
    }
    $("notes").href = rel.html_url;
    // The Linux packages: a button goes straight to its file, and says how big it is.
    for (const kind of ["deb", "rpm"]) {
      const pack = file(name => name.endsWith("." + kind));
      if (!pack) continue;
      $(kind).href = pack.browser_download_url;
      if (Number.isFinite(pack.size)) $(kind + "-size").textContent = "." + kind + " " + (pack.size / 1048576).toFixed(1) + " MB";
    }
    if (sums) $("sums").href = sums.browser_download_url;
    if (exe) {
      $("get").href = exe.browser_download_url;
      if (Number.isFinite(exe.size)) $("size").textContent = (exe.size / 1048576).toFixed(1) + " MB";
      $("file").textContent = exe.name;
    }
  } else {
    $("status").textContent = "Could not read the newest version from GitHub. The button opens the releases page instead. Reload to try again.";
  }
  box.removeAttribute("aria-busy");
})();
