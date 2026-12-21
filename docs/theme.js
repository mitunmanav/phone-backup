// Applies the saved theme before the page paints; the header button cycles Auto, Light, Dark.
(() => {
  const root = document.documentElement;
  const order = ["auto", "light", "dark"];
  const names = { auto: "Auto (follows your device)", light: "Light", dark: "Dark" };
  const bg = { light: "#F5F5F5", dark: "#000000" };
  let theme = "auto";
  let wipes = 0;
  try { theme = order.includes(localStorage.getItem("theme")) ? localStorage.getItem("theme") : "auto"; } catch {}

  function apply() {
    if (theme === "auto") root.removeAttribute("data-theme"); else root.dataset.theme = theme;
    // The browser bar color and the app picture follow the device setting by themselves; point them at the chosen theme (dark picture sources carry data-dark).
    document.querySelectorAll('meta[name="theme-color"]').forEach(m => { m.dataset.auto ??= m.content; m.content = bg[theme] || m.dataset.auto; });
    document.querySelectorAll("picture source[data-dark]").forEach(s => {
      s.dataset.media ??= s.media;
      s.media = theme === "auto" ? s.dataset.media : theme === "dark" ? "all" : "not all";
    });
    const b = document.querySelector(".theme");
    if (b) b.setAttribute("aria-label", "Theme: " + names[theme]), b.title = "Theme: " + names[theme];
  }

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
    // The new colors wipe across as one page where the browser can (site.css, "Motion"); elsewhere they just change.
    if (!document.startViewTransition || document.hidden || matchMedia("(prefers-reduced-motion: reduce)").matches) return instant();
    // A quick second click starts a new wipe: only the newest one takes the classes off when it ends.
    const run = ++wipes;
    root.classList.add("wipe", "switching");
    document.startViewTransition(apply).finished.finally(() => {
      if (run !== wipes) return;
      root.classList.remove("wipe", "switching");
    });
  });
})();
