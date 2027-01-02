// Applies the saved theme before the page paints; the header button cycles Auto, Light, Dark.
// Also marks a phone or a Linux computer, so site.css shows the words for it from the first paint on.
(() => {
  const root = document.documentElement;
  const os = navigator.userAgent;
  if (/Android|iPhone|iPad/.test(os)) root.dataset.on = "phone";
  else if (/Linux|X11/.test(os)) root.dataset.on = "linux";
  const order = ["auto", "light", "dark"];
  const names = { auto: "Auto (follows your device)", light: "Light", dark: "Dark" };
  const bg = { light: "#FFC997", dark: "#151A21" };
  let theme = "auto";
  let fades = 0;
  try {
    const saved = localStorage.getItem("theme");
    if (order.includes(saved)) theme = saved;
  } catch {}

  function apply() {
    if (theme === "auto") root.removeAttribute("data-theme"); else root.dataset.theme = theme;
    // The browser bar color and the app picture follow the device setting by themselves; point them at the chosen theme (dark picture sources carry data-dark).
    document.querySelectorAll('meta[name="theme-color"]').forEach(m => { m.dataset.auto ??= m.content; m.content = bg[theme] || m.dataset.auto; });
    document.querySelectorAll("picture source[data-dark]").forEach(s => {
      s.dataset.media ??= s.media;
      // Only the device's part of the condition changes; a width in it, for a phone's smaller picture, stays.
      s.media = theme === "auto" ? s.dataset.media : s.dataset.media.replace("(prefers-color-scheme: dark)", theme === "dark" ? "(min-width: 0px)" : "(max-width: 0px)");
    });
    const b = document.querySelector(".theme");
    if (b) b.setAttribute("aria-label", "Theme: " + names[theme]), b.title = "Theme: " + names[theme];
  }
  // The pictures on screen in the new theme, loaded and ready to paint, so none of them changes after the
  // fade has begun. A slow connection does not hold the button up for longer than a third of a second.
  const pictures = () => {
    const seen = [...document.querySelectorAll("picture img")].filter(i => { const r = i.getBoundingClientRect(); return r.bottom > 0 && r.top < innerHeight; });
    return Promise.race([Promise.allSettled(seen.map(i => i.decode())), new Promise(r => setTimeout(r, 330))]);
  };

  apply();
  document.addEventListener("DOMContentLoaded", apply);
  document.addEventListener("click", e => {
    if (!e.target.closest(".theme")) return;
    theme = order[(order.indexOf(theme) + 1) % order.length];
    try { localStorage.setItem("theme", theme); } catch {}
    // No motion under reduced motion, or in a hidden tab: change at once, with no element fading on its own.
    const instant = () => {
      root.classList.add("switching");
      apply();
      requestAnimationFrame(() => requestAnimationFrame(() => root.classList.remove("switching")));
    };
    // The old colors melt into the new ones as one page where the browser can (site.css, "Motion"); elsewhere they just change.
    if (!document.startViewTransition || document.hidden || matchMedia("(prefers-reduced-motion: reduce)").matches) return instant();
    // A quick second click starts a new fade: only the newest one takes the classes off when it ends.
    const run = ++fades;
    root.classList.add("fade", "switching");
    document.startViewTransition(async () => { apply(); await pictures(); }).finished.finally(() => {
      if (run !== fades) return;
      root.classList.remove("fade", "switching");
    });
  });
})();
