// The Microsoft Store switch. Paste the app's Store ID below (Partner Center, Product identity,
// "Store ID", such as 9NBLGGH4NNS1) and every Store button on the site appears.
// While it is empty, the Store buttons stay hidden and GitHub is the only download.
const STORE_ID = "9P7VJDB8QS36";

(() => {
  // No Store page yet: keep every Store button hidden.
  if (!STORE_ID) { for (const el of document.querySelectorAll("[data-store]")) el.hidden = true; return; }
  // Opens the Store app's page for the app; cid tells the Store's reports that the visit came from this site.
  const href = `https://apps.microsoft.com/detail/${encodeURIComponent(STORE_ID)}?referrer=appbadge&cid=website&mode=direct`;
  for (const el of document.querySelectorAll("[data-store]")) el.hidden = false;
  for (const a of document.querySelectorAll("a[data-store-link]")) {
    a.href = href;
    // Microsoft's own badge, unchanged (docs/store/badge-light.svg and badge-dark.svg). Until those
    // files are added, or if one cannot load, a plain button says the same thing.
    let img = a.querySelector("img");
    if (!img) {
      a.innerHTML = '<picture><source srcset="store/badge-dark.svg" media="(prefers-color-scheme: dark)" data-dark>' +
        '<img src="store/badge-light.svg" width="190" height="52" alt="Download from the Microsoft Store"></picture>';
      img = a.querySelector("img");
    }
    const fail = () => { a.className = "btn"; a.textContent = "Download from the Microsoft Store"; };
    if (img.complete && img.naturalWidth === 0) fail();
    else img.addEventListener("error", fail, { once: true });
  }
})();
