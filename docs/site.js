// Everything on the site that moves or answers: the courier from the app (src/ui/courier.rs), who
// comes along as you scroll, the chat on the home page, the phone in the guide, the search on
// the questions page and the cinema around the film. Every page is complete and readable without this file.
(() => {
  const still = matchMedia("(prefers-reduced-motion: reduce)");
  const $ = (s, root = document) => root.querySelector(s), $$ = (s, root = document) => [...root.querySelectorAll(s)];
  const make = (tag, cls, text) => { const e = document.createElement(tag); if (cls) e.className = cls; if (text) e.textContent = text; return e; };
  const button = (cls, text) => { const b = make("button", cls, text); b.type = "button"; return b; };
  const pick = list => list[Math.floor(Math.random() * list.length)];

  // --- Pixel art -------------------------------------------------------------------------------
  // Letters are colours: orange O and its dark D, peach P, skin S, jacket J, trousers T, shoes F, line I, paper B.
  const ink = { O: "var(--orange)", D: "var(--deep)", P: "var(--peach)", S: "var(--skin)", K: "#141414", J: "var(--jacket)", T: "#4A4D55",
                F: "var(--shoes)", I: "var(--frame)", B: "#FFF1E4", C: "currentColor" };
  // One shape for each colour, so the browser has little to draw. With "line" it is the outline around it all.
  const shape = (rows, dx = 0, dy = 0, line = false) => {
    const by = {};
    rows.forEach((r, y) => { for (const m of r.matchAll(line ? /[^.]+/g : /([^.])\1*/g)) (by[line || m[1]] ??= []).push(`M${m.index + dx} ${y + dy}h${m[0].length}v1h-${m[0].length}z`); });
    return Object.entries(by).map(([c, d]) => `<path ${line ? 'class="edge"' : `fill="${ink[c]}"`} d="${d.join("")}"/>`).join("");
  };
  const svg = (box, body) => `<svg viewBox="${box}" shape-rendering="crispEdges" aria-hidden="true" focusable="false">${body}</svg>`;
  const BOX = ["OOOOOO", "OOOOOO", "DDDDDD", "OOOOOO", "OOOOOO"];
  const ART = {
    phone: ["IIIIIIIII", "IBBBBBBBI", "IBOOOOBBI", "IBBBBBBBI", "IBOOBBBBI", "IBBBBBBBI", "IBOOOOOBI", "IBBBBBBBI", "IBOOOBBBI", "IBBBBBBBI", "IIIIBIIII", "IIIIIIIII"],
    box: BOX,
    flag: ["I.........", "IOOOOOO...", "IOOOOOOOO.", "IOOOOOO...", "IOOOO.....", "I.........", "I.........", "I.........", "I.........", "I........."],
    ask: [".IIIIIIIIII.", "IBBBBBBBBBBI", "IBBBOOOOBBBI", "IBBOOBBOOBBI", "IBBBBBBOOBBI", "IBBBBBOOBBBI", "IBBBBOOBBBBI", "IBBBBBBBBBBI", "IBBBBOOBBBBI", ".IIIIIIIIII.", "...II.......", "...I........"],
    lock: ["..IIII..", ".I....I.", ".I....I.", "IIIIIIII", "IOOOOOOI", "IOOIIOOI", "IOOIIOOI", "IOOOOOOI", "IIIIIIII"],
    wrench: ["........II..", ".......II..I", ".......IIIII", "......IIIII.", ".....OOO....", "....OOO.....", "...OOO......", "..OOO.......", ".OOO........", "OOO.........", "OO.........."],
    clap: ["II.BB.II.BB.", "BB.II.BB.II.", "IIIIIIIIIIII", "IOOOOOOOOOOI", "IOOOBOOOOOOI", "IOOOBBBOOOOI", "IOOOBBBBOOOI", "IOOOBBBOOOOI", "IOOOBOOOOOOI", "IOOOOOOOOOOI", "IIIIIIIIIIII"],
    face: ["..OOOO..", ".OOOOOO.", "..SSSS..", "..KSSK..", "..SSSS.."],
    chute: ["......OOOOOO......", "...OOOPPPPPPOOO...", "..OOOPPPOOPPPOOO..", ".OOOPPPOOOOPPPOOO.", "OOOPPPPOOOOPPPPOOO", "OOOPPPPOOOOPPPPOOO", "I..I...I..I...I..I", ".I..I..I..I..I..I.", "..I..I..II..I..I..", "...I..I.II.I..I...", "....I..IIII..I....", ".....IIIIIIII....."],
    rocket: ["......OO......", ".....OOOO.....", "....OOOOOO....", "...OOOOOOOO...", "..IDDDDDDDDI..", "..IBBBBBBBPI..", "..IBIIIIIIPI..", "..IBIOOOOIPI..", "..IBIOOOOIPI..", "..IBISSSSIPI..", "..IBIKSSKIPI..", "..IBISSSSIPI..", "..IBIIIIIIPI..", "..IBBBBBBBPI..", ".OIBBBOOBBPIO.", "OOIBBBDDBBPIOO", "OOIDDDDDDDDIOO", "OD.IIIIIIII.DO", "D............D"],
    shell: ["......OO......", ".....OOOO.....", "....OOOOOO....", "...OOOOOOOO...", "..IDDDDDDDDI..", "..IBBBBBBBPI..", "..IBIIIIIIPI..", "..IBIKKKKIPI..", "..IBIKKKKIPI..", "..IBIKKKKIPI..", "..IBIKKKKIPI..", "..IBIKKKKIPI..", "..IBIIIIIIPI..", "..IBBBBBBBPI..", ".OIBBBOOBBPIO.", "OOIBBBDDBBPIOO", "OOIDDDDDDDDIOO", "OD.IIIIIIII.DO", "D............D"],
    flame: [".PBBBBP.", ".OPBBPO.", ".OOPPOO.", "..OPPO..", "..OOOO..", "...OO..."],
    flare: ["..PBBP..", "..OPBPO.", "..OPPO..", ".O.OPO..", "...OO...", "....O..."],
    up: ["...CC...", "..CCCC..", ".CCCCCC.", "CC.CC.CC", "...CC...", "...CC...", "...CC..."],
    lid: ["OOOOOOOO", "DDDDDDDD"],
    crate: ["OOOPPOOO", "OOOPPOOO", "OOOOOOOO", "OKKOOKKO", "OOOOOOOO", "DDDDDDDD"],
    pc: ["IIIIIIIIIIIIIIIIII", "IBBBBBBBBBBBBBBBBI", "IBBOOOBBBBBBBBBBBI", "IBBOOOOOOBBPPPPBBI", "IBBOOOOOOBBBBBBBBI", "IBBOOOOOOBBPPPBBBI", "IBBDDDDDDBBBBBBBBI", "IBBBBBBBBBBPPPPBBI", "IBBBBBBBBBBBBBBBBI", "IIIIIIIIIIIIIIIIII", "IIIIIIIIIIIIIIIIII", ".......IIII.......", ".......IIII.......", "....IIIIIIIIII...."],
    cloud: ["......BBBBB......", "....BBBBBBBBB....", "...BBDBBBBBDBBB..", ".BBBBBDBBBDBBBBB.", "BBBBBBBDBDBBBBBBB", "BBBBBBBBDBBBBBBBB", "BBBBBBBDBDBBBBBBB", ".BBBBBDBBBDBBBBB.", "...BBDBBBBBDBBB.."],
    corn: [".BPB.", "BPBBP", "BBPBB", "OBOBO", "OBOBO", ".BOB."],
    seat: [".DDDDDDDDDDDD.", "DOOOOOOOOOOOOD", "DOOOOOOOOOOOOD", "DOOOOOOOOOOOOD", "DOOOOOOOOOOOOD", "DOOOOOOOOOOOOD", "DOOOOOOOOOOOOD", "DDDDDDDDDDDDDD"],
    nape: ["..OOOO..", ".OOOOOO.", "..OOOO..", "..SSSS..", "..SSSS..", ".JJJJJJ.", "JJJJJJJJ"],
  };
  // The courier: each pose is drawn once and site.css shows the parts for the current one.
  const courier = line => {
    const part = (cls, ...art) => `<g class="${cls}">${art.map(([rows, x, y]) => shape(rows, x, y, line)).join("")}`;
    return part("c-load", [BOX, 1, 0], [["S......S"], 0, 5]) + "</g>" +
      part("c-side", [["..OOOO..", "..OOOOOO", "..SSSS..", "..SSKS..", "..SSSS.."], 0, 6]) + "</g>" +
      part("c-front", [["..OOOO..", ".OOOOOO.", "..SSSS..", "..SSSS..", "..SSSS.."], 0, 6]) + part("c-eyes", [["..K..K.."], 0, 9]) + "</g></g>" +
      part("c-up", [[".JJJJJJ.", ".JJJJJJ.", "..JJJJ.."], 0, 11]) + "</g>" +
      part("c-hold", [["S......S", "J......J", "J......J"], 0, 8]) + "</g>" +
      part("c-body", [[".JJJJJJ.", "SJJJJJJS", "..JJJJ.."], 0, 11]) + "</g>" +
      part("c-out", [[".JJJJJJ.", "SJJJJJJ.", "..JJJJ.."], 0, 11]) + part("c-hand", [["S", "S"], 8, 9]) + "</g></g>" +
      part("c-a", [["..T..T..", "..F..F.."], 0, 14]) + "</g>" + part("c-b", [[".T....T.", "FF....FF"], 0, 14]) + "</g>";
  };
  const draw = (el, name, lined = false) => {
    const rows = ART[name];
    if (name === "courier") el.innerHTML = svg("-1 0 10 16", (lined ? courier(true) : "") + courier(false));
    else if (rows) el.innerHTML = svg(`0 0 ${rows[0].length} ${rows.length}`, (lined ? shape(rows, 0, 0, true) : "") + shape(rows));
    return el;
  };
  for (const el of $$("[data-px]")) draw(el, el.dataset.px);
  // What he flies with: a parachute, and a rocket with two flames that take turns.
  const gear = () => { const flame = make("span", "flame"); flame.append(draw(make("i"), "flame"), draw(make("i"), "flare")); return [flame, draw(make("span", "chute"), "chute", true), draw(make("span", "rocket"), "rocket", true)]; };
  // The rocket's smoke. The same few squares are used again and again.
  const spare = [];
  const puff = (x, y, dx, dy, big = 1) => {
    const i = spare.pop() ?? make("i", "puff");
    if (!i.isConnected) document.body.append(i);
    i.animate([{ opacity: .9, transform: `translate(${x}px, ${y}px) scale(${.5 * big})` }, { opacity: 0, transform: `translate(${x + dx}px, ${y + dy}px) scale(${1.7 * big})` }], { duration: 620 + Math.random() * 260, easing: "cubic-bezier(.2, .7, .3, 1)" }).onfinish = () => spare.push(i);
  };
  const some = n => (Math.random() * 2 - 1) * n;
  // Smoke rolls out over the ground on both sides when he takes off.
  const blast = (x, y, u) => { for (const side of [-1, 1]) for (let k = 1; k < 4; k++) puff(x, y - 2 * u, side * u * (4 + 5 * k), -u * Math.random() * 3, .7 + Math.random() * .5); };
  // Past an edge he follows the hand less and less, instead of stopping dead.
  const give = (v, min, max) => v < min ? min + (v - min) * .25 : v > max ? max + (v - max) * .25 : v;
  // How fast the hand was going when it let go. Held still for a moment, that is nothing.
  const hand = () => { let x = 0, y = 0, t = 0, vx = 0, vy = 0; return {
    to(e) { const dt = (e.timeStamp - t) / 1000; if (t && dt > 0) { const k = Math.min(1, dt * 30); vx += ((e.clientX - x) / dt - vx) * k; vy += ((e.clientY - y) / dt - vy) * k; } else if (!t) vx = vy = 0; x = e.clientX; y = e.clientY; t = e.timeStamp; },
    off(e) { const cap = v => Math.max(-1800, Math.min(1800, v)), calm = e.timeStamp - t > 90 || still.matches; t = 0; return calm ? [0, 0] : [cap(vx), cap(vy)]; } }; };

  // --- Home: he carries boxes along the top of the app's window, one after the other ---------------
  // Every walk and every rest is an animation that this script holds: it stops while he is out of
  // sight and goes on from the same place, and nothing on the page (a new theme, a new window size)
  // can end it halfway. Four boxes, and the pile goes down into the PC. Press him and he hops, or
  // sets off at once if he was resting. Drag him off, and he comes down on the window under the
  // place where you let go, and walks on from there.
  // Sent away in the footer, he makes a trip only when pressed.
  const walker = $(".walker");
  let onShift = () => {};
  if (walker) {
    const stack = $(".stack"), FAR = "translateX(calc(100cqw - 34 * var(--u)))";
    let boxes = 2, now = null, resting = false, asked = false, awake = true, seen = true, held = false, flight = null, worn = "", hop, wake;
    walker.append(...gear());
    const pile = () => stack.innerHTML = svg("0 0 13 10", [[0, 5], [7, 5], [0, 0], [7, 0]].slice(0, boxes).map(([x, y]) => shape(BOX, x, y)).join(""));
    const pose = names => { const next = "walker " + names; if (held || flight) worn = next; else walker.className = next; };
    const step = (frames, ms) => { now = walker.animate(frames, ms); if (!awake || hop || held || flight) now.pause(); return now.finished; };
    const walk = (from, to) => step([{ transform: from }, { transform: to }], Math.max(2600, Math.min(6000, walker.parentNode.clientWidth * 5.4)));
    const rest = async ms => { resting = true; await step([], ms); resting = false; };
    const mind = () => { const on = !document.hidden && !still.matches && seen; if (on === awake) return; awake = on; walker.parentNode.classList.toggle("off", !on); if (!hop && !held && !flight) on ? now?.play() : now?.pause(); };
    pile();
    const work = async () => {
      for (;;) {
        pose("there carry walk"); await walk("none", FAR);
        boxes++; pile();
        pose("there wave"); await rest(1700);
        if (!pal && !asked) { pose("there front"); await new Promise(go => { wake = go; }); wake = null; }
        asked = false;
        if (boxes === 4) { pose("there front"); stack.firstChild.animate([{ transform: "none" }, { transform: "translateY(102%)" }], { duration: 520, easing: "cubic-bezier(.6, 0, .9, .5)", fill: "forwards" }); await rest(800); boxes = 0; pile(); }
        pose("back walk"); await walk(FAR, "none");
        pose("carry"); await rest(500);
      }
    };
    onShift = () => wake?.();
    // Dragged. "translate" is his way from where he stood; his walk is a transform, so neither disturbs the other.
    const off = () => { const [x = 0, y = 0] = getComputedStyle(walker).translate.split(" ").map(parseFloat); return [x || 0, y || 0]; };
    const speed = hand();
    let grab = null, dragged = false;
    const lifted = () => {
      const [x, y] = off();
      const tilt = getComputedStyle(walker).rotate;
      if (flight) { flight.cancel(); flight = null; if (tilt !== "none") walker.animate([{ rotate: tilt }, { rotate: "0deg" }], { duration: 220, easing: "cubic-bezier(.23, 1, .32, 1)" }); } else { clearTimeout(hop); hop = 0; walker.classList.remove("hop"); worn = walker.className.replace(" land", ""); now?.pause(); }
      walker.style.translate = `${x}px ${y}px`; held = true; walker.className = `walker ${worn.includes("there") ? "there " : ""}held`;
    };
    // Down again. "at" is how far along his walk he landed: he goes on from there.
    const settle = at => { if (at !== undefined) now.currentTime = at; flight?.cancel(); flight = null; walker.style.translate = ""; walker.className = worn + " land"; if (awake) now?.play(); };
    // The flight back, worked out at once and handed to the browser to play: under his parachute, or by rocket if he was put down below.
    const fly = (vx, vy) => {
      let [x, y] = off(), t = 0;
      const up = y > 4, u = walker.offsetWidth / 10, way = [], dt = 1 / 60;
      // Resting at an end, he goes back to it. On his way, any place along the window will do.
      const long = walker.parentNode.clientWidth - 34 * u, there = worn.includes("there"), walking = now.effect.getKeyframes().length > 0, whole = now.effect.getTiming().duration;
      const was = there ? now.currentTime / whole : 1 - now.currentTime / whole, part = walking ? Math.max(.02, Math.min(.98, was + (x + vx * .3 + some(4 * u)) / long)) : was, to = (part - was) * long;
      const gust = Math.random() * 6;
      while (t < 6 && (Math.abs(x - to) > .6 || Math.abs(y) > .6 || Math.abs(vx) > 12)) {
        const air = up ? 0 : Math.min(1, t * 2, -y / (12 * u)), swing = air * Math.sin(t * 2.6 + gust);
        way.push({ translate: `${(x + swing * 2.4 * u).toFixed(1)}px ${y.toFixed(1)}px`, rotate: `${(up ? vx * .02 : Math.max(-22, Math.min(22, air * Math.cos(t * 2.6 + gust) * 8 + vx * .04))).toFixed(1)}deg` });
        t += dt; vx += (-16 * (x - to) - 8 * vx) * dt; x += vx * dt; vy *= Math.exp(-5 * dt);
        const pull = -y * Math.min(1, dt * (up ? 5 : 3.4)), cap = (up ? 1300 * Math.min(1, t / .7) ** 2 + 20 : 420) * dt;
        y += Math.max(-cap, Math.min(cap, pull + Math.sign(-y) * Math.min(90 * dt, Math.abs(y + pull)))) + vy * dt;
      }
      way.push({ translate: `${to.toFixed(1)}px 0px`, rotate: "0deg" });
      walker.className = `walker ${worn.includes("there") ? "there " : ""}${up ? "rise" : "fall"}`;
      const mine = flight = walker.animate(way, { duration: t * 1000 + 16, fill: "forwards" });
      walker.style.translate = "";
      const smoke = up && setInterval(() => { if (flight !== mine) return clearInterval(smoke); const r = walker.getBoundingClientRect(); puff(r.left + r.width / 2 + some(u), r.bottom + 4 * u, some(3 * u), 12 * u); }, 45);
      mine.onfinish = () => settle(walking ? (there ? part : 1 - part) * whole : undefined);
    };
    walker.addEventListener("pointerdown", e => {
      if (e.button || !e.isPrimary) return;
      const [x, y] = off(), r = walker.getBoundingClientRect();
      dragged = false; grab = { x: e.clientX, y: e.clientY, dx: x, dy: y, left: x - r.left, right: x + innerWidth - r.right, top: y - r.top, bottom: y + innerHeight - r.bottom };
      walker.setPointerCapture(e.pointerId); speed.to(e);
      if (flight) lifted();
    });
    walker.addEventListener("pointermove", e => {
      if (!grab || !e.isPrimary) return;
      const x = e.clientX - grab.x, y = e.clientY - grab.y;
      if (!dragged && Math.hypot(x, y) < 6) return;
      if (!held) lifted();
      dragged = true; speed.to(e);
      walker.style.translate = `${Math.max(grab.left, Math.min(grab.right, grab.dx + x))}px ${give(grab.dy + y, grab.top, grab.bottom)}px`;
    });
    const drop = e => { grab = null; if (!held) return; held = false; const v = speed.off(e); still.matches ? settle() : fly(...v); };
    walker.addEventListener("pointerup", drop);
    walker.addEventListener("pointercancel", drop);
    walker.addEventListener("click", () => {
      if (dragged) { dragged = false; return; }
      if (still.matches) { boxes = boxes === 4 ? 1 : boxes + 1; pile(); return; }
      if (wake && !flight) return wake();
      if (resting && !flight) { asked = true; now.finish(); return; }
      if (!now || flight) return;
      now.pause(); clearTimeout(hop); walker.classList.add("hop");
      hop = setTimeout(() => { hop = 0; walker.classList.remove("hop"); if (awake) now.play(); }, 840);
    });
    if (still.matches) { boxes = 3; pile(); pose("there wave"); }
    else { pose("carry"); setTimeout(work, 700); }
    new IntersectionObserver(list => { seen = list.at(-1).isIntersecting; mind(); }).observe(walker.parentNode);
    document.addEventListener("visibilitychange", mind);
    still.addEventListener("change", mind);
  }

  // --- The courier comes along ------------------------------------------------------------------
  // Under a parachute while you scroll down, in a rocket while you scroll up, and on his feet when you
  // stop. He lives in the bottom right corner. Wherever you drag or throw him, he glides that way on the wind
  // and walks the rest. He never stands on exactly the same spot. A short scroll does not move him. He talks
  // about the part you are reading, and a press gets a joke.
  // A phone has no free margin for him, so there he does not fly along: he stands in the empty strip at the end
  // of a part, scrolls away with it, and speaks only when pressed.
  const JOKES = ["Careful. This side up.", "That tickles.", "Photos are light. Videos are leg day.", "I am eight pixels wide and very proud of it.", "I would shake your hand, but mine is one pixel.",
    "My lunch break was in version 1.0.", "I never peek inside the boxes. Courier's honour.", "Two copies are better than one. Two of me would be too many.", "Drag me. Go on. I have a parachute.", "No, I do not deliver pizza. I have asked.",
    "Yes, I have a rocket. No, it is not in the budget.", "Four boxes is my limit. Do not tell the boss.", "I was drawn in an afternoon. It shows. I like it.", "My cap has its own fan club. It is me."];
  const FLUNG = ["Again! Again!", "My hat stayed on. Did you see?", "Next time, warn me.", "Nice view from up there.", "I meant to land there."];
  const GLIDE = ["Mind your head!", "I packed this one myself.", "Lovely view of the footnotes.", "Is that the footer? Hello, footer!", "Slow down, I am reading."];
  const LANDED = ["Ten out of ten. I judged it myself.", "Soft landing. Nobody clapped.", "Still in one piece. So is the box.", "And that is how you skip the stairs."];
  const FLY = ["Wheeee!", "Forgot something up there?", "Next stop: the menu.", "Do not tell the parachute.", "This is faster than the lift."];
  const DOCKED = ["Fuel is expensive. Decide where you are going.", "Rocket parked. Do not touch, it is hot.", "Up, down, up. This is my cardio.", "One small step for a very small man."];
  let pal = null;
  const tell = (text, ms) => pal?.tell(text, ms);
  // Called back from his box, he starts on the ground and stays until the next scroll.
  function hire(called = false) {
    const el = make("div", "pal"), body = button("pal-body"), bubble = make("div", "bubble"), words = make("p"), bye = button("bye", "Send him away"), count = make("span", "count-down");
    body.setAttribute("aria-label", "The courier. Press for a joke.");
    count.setAttribute("aria-hidden", "true");
    const shell = draw(make("span", "shell"), "shell", true);
    body.append(...gear(), draw(make("span", "toss"), "box", true), draw(make("span", "guy"), "courier", true), make("span", "zzz", "z z z"), count);
    bubble.append(words, bye);
    bubble.hidden = true;
    el.append(bubble, body);
    document.body.append(shell, el);
    const show = on => { el.hidden = !on; };
    show(false);

    const s = { x: innerWidth, y: -200, vx: 0, v: 0, run: false, last: 0, scrolled: -1e9, up: false, out: false, vy: 0, held: false, floor: false, asleep: false, flew: null, since: 0, talked: -1e9, launch: 0, lift: 0, smoked: 0, from: scrollY, spot: 0, wind: 0, touch: 0, rush: false };
    let top = scrollY, last = scrollY, quiet, hush, said = new Set(), part = null, shown = "";
    // His size and the window's, read only when they can have changed: asking on every frame makes the browser lay the page out again.
    let W = 50, H = 80, u = 5, wide = 0, high = 0;
    const measure = () => { W = body.offsetWidth || W; H = body.offsetHeight || H; u = W / 10; wide = document.documentElement.clientWidth; high = innerHeight; };
    const pose = (...names) => { const next = "pal " + names.join(" ") + (s.x + W / 2 < wide / 2 ? " west" : ""); if (next !== shown) el.className = shown = next; };
    const say = (text, ms = 5200) => {
      words.textContent = text; bubble.hidden = false; clearTimeout(hush);
      hush = setTimeout(function shut() { if (bubble.matches(":hover, :focus-within")) hush = setTimeout(shut, 1500); else bubble.hidden = true; }, ms);
    };
    // His corner: the free margin on the right, or the edge of a narrow window. Anywhere within reach of it is home.
    const home = () => { const free = (wide - 1200) / 2; return wide - W - (free > 90 ? (free - W) / 2 : Math.max(12, 3 * u + 2)); };
    const reach = () => W * .44;
    // The same width as in site.css, "Small screens".
    const small = matchMedia("(max-width: 999px)"), strips = $$("main > section, .sheets > section, .legal");
    // His height there: 16 dots of 3px.
    const TALL = 48;
    let settling;
    // The lowest strip in the window that is high enough for him. With none there, he stays where he was, out of sight.
    const plant = () => {
      if (!s.out) return show(false);
      measure();
      const spot = strips.findLast(p => { const end = p.getBoundingClientRect().bottom; return end > 2 * TALL && end <= high + 1 && parseFloat(getComputedStyle(p).paddingBottom) >= TALL; });
      if (!spot || (spot === el.parentNode && !el.hidden)) return;
      spot.append(el); show(true); bubble.hidden = true;
      el.style.transform = body.style.rotate = "";
      s.x = wide; s.floor = true; pose(still.matches ? "" : "land");
      if (!still.matches) idle();
    };
    measure();
    const place = () => { el.style.transform = `translate3d(${s.x.toFixed(1)}px, ${s.y.toFixed(1)}px, 0)`; body.style.rotate = `${s.lean ?? 0}deg`; };

    // Standing still for a while, he keeps himself busy. Nothing runs longer than a few seconds.
    function idle(turn = 0) {
      clearTimeout(quiet);
      s.asleep = false;
      quiet = setTimeout(() => {
        if (!s.floor || document.hidden) return idle(turn);
        const line = part?.dataset.say, trip = s.flew;
        s.flew = null;
        if (small.matches) { if (turn > 4) { pose("nap"); s.asleep = true; return; } pose(pick(["wave", "sit", "look"])); }
        else if (trip !== "flung" && line && !said.has(line)) { said.add(line); pose("wave"); say(line); }
        else if (trip === "flung" || (trip && Math.random() < 0.5)) { pose("wave"); say(pick(trip === "flung" ? FLUNG : trip === "rise" ? DOCKED : LANDED), 3600); }
        else if (turn > 4) { pose("nap"); s.asleep = true; return; }
        else pose(pick(["wave", "juggle", "sit", "look"]));
        idle(turn + 1);
      }, turn ? 5200 : 1100);
    }
    const COUNT = 620; // Milliseconds from "3" to lift-off.
    function frame(now) {
      const dt = Math.min(0.04, (now - s.last) / 1000 || 0.016); s.last = now;
      const speed = (scrollY - top) / dt; top = scrollY; s.v += (speed - s.v) * Math.min(1, dt * 9);
      const moving = now - s.scrolled < 420, floor = high - H, tx = home();
      // Going up from the ground, the rocket counts down first. In the air there is no time for that.
      if (s.up && moving && !s.held && !s.launch && !s.rush && Math.abs(s.y - floor) < 2 && Math.abs(s.x - tx) <= reach() + 1) { s.launch = now; s.fired = false; }
      const left = s.launch ? COUNT - (now - s.launch) : 0;
      if (left <= 0 && !(s.up && moving)) s.launch = 0;
      const counting = left > 0 && !s.held, flying = !counting && (s.up && moving || (!s.out && s.flew === "rise"));
      if (s.held) { /* The pointer moves him. */ }
      else if (counting) { s.y = floor; count.textContent = Math.ceil(left / COUNT * 3); if (left < 130 && !s.fired) { s.fired = true; blast(s.x + W / 2, innerHeight, u); } }
      else if (s.touch) {
        // On the ground. Too far from his corner, he finds his feet and walks there.
        const far = tx + s.spot - s.x, pace = now - s.touch < 340 ? 0 : Math.sign(far) * Math.min(62 * u, 40 + Math.abs(far) * 5);
        s.vx += (pace - s.vx) * Math.min(1, dt * 9); s.x += Math.abs(s.vx * dt) > Math.abs(far) ? far : s.vx * dt; s.y = floor;
      }
      else {
        // The wind swings him from side to side, less and less towards the ground, and he steers for his corner.
        const above = floor - s.y, secs = moving || flying ? .7 : Math.max(.45, above / 330), wind = flying ? 0 : Math.min(1, Math.max(0, above) / (1.6 * H)) * Math.sin(now / 560 + s.wind) * 17 * u;
        s.vx += (Math.max(-84 * u, Math.min(84 * u, (tx + s.spot - s.x) / secs)) + wind - s.vx) * Math.min(1, dt * 3.4); s.x += s.vx * dt; s.vy *= Math.exp(-5 * dt);
        // Thrown at a side of the window, he comes back off it.
        if (s.x < 0 || s.x > wide - W) { s.x = Math.max(0, Math.min(wide - W, s.x)); s.vx *= -.35; }
        const ty = s.out ? (moving ? high * 0.46 - Math.max(-0.26, Math.min(0.26, s.v / 9000)) * high : floor) : -H - 130;
        const step = (ty - s.y) * Math.min(1, dt * 4.5), cap = (flying ? 60 + 1500 * Math.min(1, (now - s.lift) / 600) ** 2 : moving || !s.out ? 900 : 380) * dt;
        s.y += Math.max(-cap, Math.min(cap, step + (moving ? 0 : Math.sign(ty - s.y) * Math.min(110 * dt, Math.abs(ty - s.y - step))))) + s.vy * dt;
        if (s.out && s.y > floor) s.y = floor;
      }
      const down = !s.held && !counting && s.out && !moving && Math.abs(s.y - floor) < 1, near = Math.abs(s.x - tx) <= reach();
      const landed = down && (s.touch ? Math.abs(tx + s.spot - s.x) < 1 : near);
      if (!down) s.touch = 0;
      else if (!landed && !s.touch) { s.touch = now; s.vx = 0; }
      const lean = down || counting ? 0 : flying ? Math.sin(now / 260) * 1.5 + s.vx * 0.03 : Math.max(-24, Math.min(24, (s.held ? Math.sin(now / 420) * 7 : 0) + s.vx * 0.07)) * (s.held ? 1 : Math.max(0, Math.min(1, (floor - s.y) / H - .15)));
      s.lean = down ? 0 : (s.lean ?? 0) + (lean - (s.lean ?? 0)) * Math.min(1, dt * 10);
      if (landed) {
        const walked = s.touch; s.touch = 0; s.rush = false; s.wind = Math.random() * 6; s.spot = some(reach() * .9);
        s.y = floor; s.vx = 0; s.run = false; s.floor = true; s.vy = 0; s.way = ""; s.from = scrollY; bubble.hidden = true; place(); pose(walked ? "" : "land"); idle(); return;
      }
      s.floor = false;
      const way = s.held ? "held" : counting ? "launch" : flying ? "rise" : s.touch ? (now - s.touch < 340 ? "land" : "walk") : "fall";
      if (way === "rise" && s.way !== "rise") s.lift = now;
      // The engine stops: the empty rocket drops away and his parachute opens.
      if (way === "fall" && s.way === "rise" && s.out) shell.animate([{ opacity: 1, transform: `translate(${s.x - 2 * u}px, ${s.y - 3 * u}px)` }, { opacity: 0, transform: `translate(${s.x - 12 * u}px, ${s.y + 40 * u}px) rotate(-95deg)` }], { duration: 700, easing: "cubic-bezier(.3, .2, .7, .8)" });
      if (flying && now - s.smoked > 42) { s.smoked = now; puff(s.x + W / 2 + some(u), s.y + H + 4 * u, some(3 * u), 10 * u + Math.min(160, Math.abs(s.v) * .06)); }
      s.way = way;
      pose(way, ...(way === "walk" && tx + s.spot > s.x ? ["west"] : []));
      if (!s.held && !counting && moving) {
        if (s.flew !== way) { s.flew = way; s.since = now; }
        // On a long trip he has something to shout, now and then.
        else if (now - s.since > 1100 && now - s.talked > 14000 && bubble.hidden && s.out) { s.talked = now; say(pick(way === "rise" ? FLY : GLIDE), 1900); }
      }
      place();
      if (!s.out && s.y < -H - 100) { s.run = false; s.launch = 0; s.way = ""; s.rush = false; show(false); return; }
      requestAnimationFrame(frame);
    }
    const go = () => { if (!s.run && !small.matches) { s.run = true; s.floor = false; s.last = performance.now(); top = scrollY; clearTimeout(quiet); measure(); requestAnimationFrame(frame); } };
    const stand = () => { if (small.matches) return plant(); measure(); s.x = home(); s.y = high - H; s.lean = 0; place(); pose(); };

    const enter = on => {
      s.out = on;
      if (small.matches) return plant();
      if (on) { if (el.hidden) { show(true); measure(); s.x = home(); s.y = -H - 90; } }
      else bubble.hidden = true;
      if (still.matches) { show(on); stand(); } else if (on || !el.hidden) go();
    };
    let first = called;
    const band = $(".band"), seen = band && new IntersectionObserver(e => { if (first) { first = false; return; } enter(!e.at(-1).isIntersecting); }, { rootMargin: "-90px 0px 0px" });
    seen?.observe(band);
    // The part at the middle of the window. On the features page sheets lie over each other: the last one is on top.
    const told = $$("[data-say]"), inView = new Map();
    const parts = new IntersectionObserver(list => {
      for (const e of list) inView.set(e.target, e.isIntersecting);
      part = told.findLast(p => inView.get(p)) ?? null;
      if (still.matches && !el.hidden) stand();
      if (s.floor && s.asleep) idle();
    }, { rootMargin: "-50% 0px -49% 0px" });
    for (const p of told) parts.observe(p);
    const onScroll = () => {
      if (small.matches) { clearTimeout(settling); settling = setTimeout(plant, 160); return; }
      const now = performance.now(), y = scrollY;
      if (now - s.scrolled > 420) s.from = last;
      if (y !== last) s.up = y < last;
      last = y; s.scrolled = now;
      if (el.hidden || still.matches || (s.floor && s.out && Math.abs(y - s.from) < 160)) return;
      // What he says standing up goes when you move on; what he shouts in the air stays for its two seconds.
      if (s.floor && !bubble.matches(":hover, :focus-within")) bubble.hidden = true;
      go();
    };
    const onSize = () => {
      // From a phone's width to a wider one he comes out of his strip, and the other way round he finds one.
      if (small.matches) return plant();
      if (el.parentNode !== document.body) { document.body.append(el); s.floor = false; }
      measure(); if (!el.hidden) still.matches ? stand() : go();
    };
    addEventListener("scroll", onScroll, { passive: true });
    addEventListener("resize", onSize);

    let grab = null, dragged = false;
    const speed = hand();
    // He can be caught in the air, and follows the hand exactly. Let go, he keeps its speed and then flies home.
    body.addEventListener("pointerdown", e => {
      if (e.button || !e.isPrimary || small.matches) return;
      dragged = false; grab = { x: e.clientX, y: e.clientY, dx: e.clientX - s.x, dy: e.clientY - s.y }; body.setPointerCapture(e.pointerId); speed.to(e);
      if (!s.floor && !still.matches) { s.held = true; s.launch = 0; go(); }
    });
    body.addEventListener("pointermove", e => {
      if (!grab || !e.isPrimary || (!dragged && Math.hypot(e.clientX - grab.x, e.clientY - grab.y) < 6)) return;
      if (!dragged) { dragged = s.held = true; s.launch = 0; bubble.hidden = true; if (still.matches) pose("held"); else go(); }
      speed.to(e);
      const x = give(e.clientX - grab.dx, 0, wide - W); s.vx = Math.max(-500, Math.min(500, (x - s.x) * 8)); s.x = x; s.y = give(e.clientY - grab.dy, 0, high - H);
      if (still.matches) place();
    });
    const drop = e => { grab = null; if (!s.held) return; s.held = false; const v = speed.off(e); if (still.matches) return stand(); [s.vx, s.vy] = v; if (dragged) s.flew = "flung"; go(); };
    body.addEventListener("pointerup", drop);
    body.addEventListener("pointercancel", drop);
    body.addEventListener("click", () => { if (dragged) { dragged = false; return; } say(pick(JOKES)); if (s.floor && !still.matches) { pose("hop"); idle(1); } });

    bye.addEventListener("click", () => leave());
    function leave() {
      try { localStorage.setItem("courier", "away"); } catch {}
      seen?.disconnect(); parts.disconnect(); clearTimeout(quiet); clearTimeout(hush); clearTimeout(settling);
      removeEventListener("scroll", onScroll); removeEventListener("resize", onSize);
      s.run = true; el.remove(); shell.remove(); pal = null; label();
    }
    // The arrow to the top: no countdown, he leaves with you.
    const rush = () => { if (el.hidden || still.matches || s.held || small.matches) return; if (s.floor) blast(s.x + W / 2, innerHeight, u); s.rush = true; s.flew = "rise"; bubble.hidden = true; };
    pal = { leave, rush, tell: (text, ms) => { if (!el.hidden && !small.matches) say(text, ms); } };
    if (called) {
      show(true); s.out = s.floor = true; stand();
      say(pick(["Miss me? I was in the box.", "You rang?", "That box is smaller than it looks.", "Back on duty."]), 4200);
      if (!still.matches) { pose("hop"); idle(1); }
    }
  }
  // Sent away, he leaves his box in the corner. Press it and he climbs out. The footer has a switch too.
  const crate = button("crate"), call = $(".call");
  crate.setAttribute("aria-label", "Bring the courier back");
  crate.title = "Bring the courier back";
  crate.append(draw(make("span", "lid"), "lid"), draw(make("span", "crate-box"), "crate"));
  ($("footer") ?? document.body).append(crate);
  const label = () => { crate.hidden = !!pal; if (call) call.textContent = pal ? "Send the courier away" : "Bring the courier back"; };
  const back = () => { try { localStorage.removeItem("courier"); } catch {} hire(true); label(); onShift(); };
  crate.addEventListener("click", back);
  let away = false;
  try { away = localStorage.getItem("courier") === "away"; } catch {}
  if (!away) hire();
  if (call) {
    call.hidden = false;
    call.addEventListener("click", () => pal ? pal.leave() : back());
  }
  label();
  // --- Back to the top: an arrow over his head, once two screens have gone by. You can see through it
  // while you read on; turn back up and it is solid, because then you may want it. -------------------
  const lift = draw(button("to-top"), "up");
  lift.setAttribute("aria-label", "Back to the top");
  lift.title = "Back to the top";
  lift.hidden = true;
  document.body.append(lift);
  let seenAt = scrollY;
  const height = () => {
    const y = scrollY, far = y > innerHeight * 1.8;
    if (lift.hidden === far) lift.hidden = !far;
    if (Math.abs(y - seenAt) < 24) return;
    lift.classList.toggle("wanted", y < seenAt); seenAt = y;
  };
  addEventListener("scroll", height, { passive: true });
  height();
  lift.addEventListener("click", () => { pal?.rush(); scrollTo({ top: 0, behavior: still.matches ? "instant" : "smooth" }); $(".brand")?.focus({ preventScroll: true }); });
  // Things he has an opinion about.
  document.addEventListener("click", e => {
    if (e.target.closest("[data-store-link], [data-github]")) tell("Good choice. I will start stretching.");
    else if (e.target.closest(".theme")) { const t = document.documentElement.dataset.theme; tell(t === "dark" ? "Night shift. My favourite." : t === "light" ? "Sunglasses would be nice." : "You choose. I can work in any light."); }
  });
  document.addEventListener("copy", () => tell("Copying? That is my job."));
  let leftAt = 0;
  document.addEventListener("visibilitychange", () => {
    if (document.hidden) leftAt = Date.now();
    else if (leftAt && Date.now() - leftAt > 30000) tell("You came back. I did not cry.");
  });

  // --- Home: ask the courier. The questions and answers are in the page; this turns them into a chat ---
  const chat = $(".chat");
  if (chat) {
    const log = $(".log", chat), chips = make("div", "chips"), pairs = $$(".pair", log);
    log.setAttribute("role", "log");
    log.setAttribute("aria-label", "Chat with the courier");
    log.tabIndex = 0; // So the arrow keys can scroll it.
    chips.setAttribute("role", "group");
    chips.setAttribute("aria-label", "Questions to ask");
    const follow = () => log.scrollTo({ top: log.scrollHeight, behavior: still.matches ? "auto" : "smooth" });
    let left = pairs.length - 1, talking = Promise.resolve();
    const answer = pair => new Promise(done => {
      const reply = $(".a", pair), dots = make("div", "dots");
      reply.hidden = true;
      pair.hidden = false;
      log.append(pair);
      if (still.matches) { reply.hidden = false; follow(); return done(); }
      dots.append(make("i"), make("i"), make("i"));
      pair.append(dots);
      follow();
      setTimeout(() => { dots.remove(); reply.hidden = false; follow(); done(); }, 850);
    });
    for (const pair of pairs.slice(1)) {
      const chip = button("chip", $(".q", pair).textContent);
      pair.hidden = true;
      chip.addEventListener("click", () => {
        const next = chip.nextElementSibling ?? chip.previousElementSibling;
        chip.remove();
        next?.focus({ preventScroll: true });
        talking = talking.then(() => answer(pair)).then(() => {
          if (--left) return;
          const end = make("div", "pair"), a = make("div", "a"); a.append(draw(make("span", "face"), "face"), make("p", "", "That is all I know by heart. The questions page has the rest.")); end.append(a); log.append(end); chips.remove(); follow();
        });
      });
      chips.append(chip);
    }
    chat.append(chips);
    chat.classList.add("live");
  }

  // --- Guide: one phone that stays while the steps go by -------------------------------------------
  // Each step has its own phone in the page. On a wide window they all move to one spot beside the
  // steps, and only the one for the step you are reading shows: it looks like one phone, changing.
  const wide = matchMedia("(min-width: 1000px) and (min-height: 680px)");
  for (const run of $$(".run")) {
    const stops = $$(".stop", run), phones = stops.map(s => $(".handset", s)), rig = make("div", "rig"), cord = make("span", "cord");
    let on = -1;
    rig.append(cord);
    const show = n => {
      if (n === on) return;
      phones.forEach((p, i) => { p.classList.toggle("was", i === on); p.classList.toggle("here", i === n); });
      stops.forEach((s, i) => s.classList.toggle("now", i === n));
      rig.dataset.cable = phones[n].dataset.cable ?? "out";
      on = n;
    };
    const arrange = () => {
      run.classList.toggle("rigged", wide.matches);
      if (wide.matches) { run.append(rig); rig.append(...phones); } else { rig.remove(); stops.forEach((s, i) => s.append(phones[i])); }
    };
    arrange();
    show(0);
    wide.addEventListener("change", arrange);
    const reading = new IntersectionObserver(list => { for (const e of list) if (e.isIntersecting) show(stops.indexOf(e.target)); }, { rootMargin: "-50% 0px -49% 0px" });
    for (const s of stops) reading.observe(s);
  }
  // Phones to practise on. Press the marked line to go to the next screen.
  for (const phone of $$(".handset")) {
    const screens = $$(".screen", phone);
    if (screens.length < 2) continue;
    const show = (n, focus) => { screens.forEach((x, i) => x.hidden = i !== n); if (focus) $("button", screens[n])?.focus({ preventScroll: true }); };
    screens.forEach((screen, i) => {
      const hit = $("button", screen);
      if (!hit) return;
      let taps = Number(hit.dataset.taps ?? 1);
      const start = taps, hint = $(".hint", screen), first = hint?.textContent;
      hit.disabled = false;
      hit.addEventListener("click", () => {
        if (--taps > 0) { hint.textContent = taps === 1 ? "1 more tap" : `${taps} more taps`; return; }
        taps = start;
        if (hint) hint.textContent = first;
        show((i + 1) % screens.length, true);
        if (i === screens.length - 2) tell(pick(["Look at you. A natural.", "Now do that on the real one.", "And nothing exploded. Lovely."]), 3600);
      });
    });
    show(0);
    phone.classList.add("live");
  }

  // --- A link to a part that is folded away opens it (questions, download) ---
  const unfold = () => {
    const d = location.hash.length > 1 && document.getElementById(location.hash.slice(1))?.closest("details");
    if (d) { d.open = true; d.scrollIntoView(); }
  };

  // --- On slow internet the letters come late and move the page. Jump once more then, unless you have moved on.
  // Back and reload put you where you were, so they are left alone ---
  if (location.hash.length > 1 && performance.getEntriesByType?.("navigation")[0]?.type === "navigate") {
    let stay = true;
    const moved = () => { stay = false; }, hands = ["wheel", "touchstart", "pointerdown", "keydown"];
    for (const h of hands) addEventListener(h, moved, { once: true, passive: true });
    const again = () => { if (stay) document.getElementById(location.hash.slice(1))?.scrollIntoView({ behavior: "instant" }); };
    document.fonts?.addEventListener("loadingdone", again, { once: true });
  }

  // --- Questions page: search ----------------------------------------------------------------------
  // Every question carries other words people use for it (data-also). A word counts most in the
  // question, then in those, then in the answer; rare words count more than common ones; endings do
  // not matter; and a word nobody uses is read as the nearest one that somebody does.
  const find = $(".find");
  if (find) {
    const field = $("input", find), found = $(".found"), list = $(".qa", found), count = $(".count", found), none = $(".none", found), rest = $$("main > section, main > .maps");
    const SMALL = new Set("a an the is it its i im my me we you your do does did can could will would should how what why when where which who to of in on for with and or if be are was am this that there have has get got not no dont doesnt cant wont need want please about from at by so".split(" "));
    const split = text => text.toLowerCase().normalize("NFKD").replace(/[\u0300-\u036f'\u2019]/g, "").replace(/\bwi[- ]fi\b/g, "wifi").replace(/\bwhats app\b/g, "whatsapp").split(/[^\p{L}\p{N}]+/u).filter(Boolean);
    const stem = w => { const s = w.replace(/(ations?|ings?|ions?|ie[sd]|ers?|ed|es|s|e|y)$/, ""); return (s.length > 2 ? s : w).replace(/(.)\1$/, "$1"); };
    // How many letters must change, move or go to turn one word into the other.
    const apart = (a, b) => {
      let two = [], one = [...Array(b.length + 1).keys()];
      for (let i = 1; i <= a.length; i++) {
        const row = [i];
        for (let j = 1; j <= b.length; j++) {
          row[j] = Math.min(one[j] + 1, row[j - 1] + 1, one[j - 1] + (a[i - 1] !== b[j - 1]));
          if (i > 1 && j > 1 && a[i - 1] === b[j - 2] && a[i - 2] === b[j - 1]) row[j] = Math.min(row[j], two[j - 2] + 1);
        }
        two = one; one = row;
      }
      return one[b.length];
    };
    // A word that is there as typed is all we need: "free" should not bring up "freeze".
    const same = ([typed, q], w) => typed.length > 3 && q === w ? 1 : 0;
    // q is a typed word, whole and without its ending; w is a word of the page without its ending.
    const close = ([typed, q], w) => q === w ? 1 : typed.length > 1 && w.startsWith(typed) ? 0.75 : w.length > 3 && w.length > q.length * 0.7 && q.startsWith(w) ? 0.6 : 0;
    const typo = ([, q], w) => q.length > 3 && w.length > 3 && Math.abs(q.length - w.length) < 3 && apart(q, w) <= (q.length > 6 ? 2 : 1) ? 0.4 : 0;
    const all = $$("main .qa details").map(d => ({ d, home: d.parentNode, fields: [[5, $("summary", d).textContent], [4, d.dataset.also], [1, [...d.children].slice(1).map(e => e.textContent).join(" ")]].map(([worth, text]) => [worth, [...new Set(split(text).map(stem))]]) }));
    let shown = [];
    // The best place it is found counts in full; the other places add a little.
    const best = (a, q, test) => { const at = a.fields.map(([worth, words]) => worth * Math.max(0, ...words.map(w => test(q, w)))), most = Math.max(...at); return most + 0.25 * (at.reduce((x, y) => x + y) - most); };
    const mark = (cards, words) => {
      if (!globalThis.Highlight) return;
      const spots = [];
      for (const card of cards) {
        const walk = document.createTreeWalker(card, NodeFilter.SHOW_TEXT);
        while (walk.nextNode()) for (const m of walk.currentNode.data.matchAll(/wi-fi|[\p{L}\p{N}]+/giu)) {
          const w = stem(split(m[0])[0] ?? "");
          if (words.some(([q, test]) => test(q, w) >= 0.4)) { const r = new Range(); r.setStart(walk.currentNode, m.index); r.setEnd(walk.currentNode, m.index + m[0].length); spots.push(r); }
        }
      }
      CSS.highlights.set("found", new Highlight(...spots));
    };
    const search = () => {
      const typed = field.value.trim(), words = split(typed), main = words.filter(w => !SMALL.has(w)), ask = [...new Set(main.length ? main : words)].map(w => [w, stem(w)]);
      const on = typed.length > 1;
      if (!on && found.hidden) return;
      const first = found.hidden;
      // A search closes every answer; clearing it opens again those that were open before it.
      if (first || !on) {
        for (const a of all) { if (first) a.was = a.d.open; a.home.append(a.d); a.d.open = !on && a.was; }
        if (!on) shown = [];
      }
      found.hidden = !on;
      for (const r of rest) r.hidden = on;
      globalThis.CSS?.highlights?.delete("found");
      if (!on) return;
      const used = [], score = new Map(all.map(a => [a, 0]));
      for (const q of ask) {
        let test, marks;
        for (const candidate of [same, close, typo]) {
          const m = all.map(a => best(a, q, candidate));
          if (m.some(Boolean)) { test = candidate; marks = m; break; }
        }
        if (!test) continue;
        used.push([q, test]);
        const rare = Math.log(1 + all.length / marks.filter(Boolean).length);
        marks.forEach((m, i) => { if (m) score.set(all[i], score.get(all[i]) + m * rare + 3 * rare); });
      }
      const order = all.filter(a => score.get(a)).sort((a, b) => score.get(b) - score.get(a)), top = order.length && score.get(order[0]);
      const show = order.filter(a => score.get(a) > top * 0.45).slice(0, 6);
      const hits = show.length, firstHit = show[0]?.d;
      if (hits !== shown.length || show.some((a, i) => a !== shown[i])) {
        for (const a of all) a.home.append(a.d);
        list.replaceChildren(...show.map(a => a.d));
        shown = show;
      }
      for (const a of all) { const open = a.d === firstHit; if (a.d.open !== open) a.d.open = open; }
      list.hidden = !hits;
      mark(show.map(a => a.d), used);
      count.textContent = hits ? (hits === 1 ? "1 answer" : `${hits} answers, best first`) : `Nothing about \u201c${typed}\u201d yet.`;
      none.classList.toggle("alone", !hits);
      if (!hits) tell("That one is not in my bag.", 3200);
    };
    field.addEventListener("input", search);
    field.addEventListener("keydown", e => {
      if (e.key === "Enter" && !found.hidden) $("summary", list)?.focus();
      if (e.key === "Escape") { field.value = ""; search(); }
    });
    for (const b of $$(".tries button", find)) b.addEventListener("click", () => { field.value = b.textContent; search(); });
    const clear = () => { field.value = ""; search(); };
    $("button", none).addEventListener("click", () => { clear(); field.focus(); });
    addEventListener("hashchange", () => { if (field.value) clear(); });
  }
  addEventListener("hashchange", unfold);
  unfold();

  // A button that hands a link on: in the device's own share window where there is one; anywhere else the link is copied.
  const passOn = (b, text, title, url) => {
    const what = navigator.share ? text : "Copy the link";
    b.hidden = !(navigator.share || navigator.clipboard);
    b.textContent = what;
    const said = text => { b.textContent = text; setTimeout(() => b.textContent = what, 2000); };
    b.addEventListener("click", async () => {
      try { if (navigator.share) { await navigator.share({ title, url }); return; } } catch (e) { if (e.name === "AbortError") return; }
      try { await navigator.clipboard.writeText(url); said("Link copied"); } catch { said("Could not copy"); }
    });
  };

  // --- Promo page: a small cinema. The lights go down while the film plays, and he watches it too ---
  const film = $(".cinema video");
  if (film) {
    const room = $(".cinema"), scenes = $$(".scenes button");
    const lights = on => room.classList.toggle("playing", !on);
    film.addEventListener("play", () => { room.classList.add("open"); lights(false); });
    film.addEventListener("pause", () => lights(true));
    film.addEventListener("ended", () => { lights(true); tell("That was me! Did you see me?", 4200); });
    for (const b of scenes) b.addEventListener("click", () => { film.currentTime = Number(b.dataset.at); film.play(); film.scrollIntoView({ block: "center", behavior: still.matches ? "auto" : "smooth" }); });
    film.addEventListener("timeupdate", () => { const now = scenes.findLast(b => film.currentTime >= Number(b.dataset.at) - 0.05); for (const b of scenes) b === now && film.currentTime > 0 ? b.setAttribute("aria-current", "true") : b.removeAttribute("aria-current"); });
    passOn($(".share"), "Share the film", "Phone Backup, the film", "https://phonebackup.oddlybuilt.in/promo");
  }

  // --- On a phone: the link to the download, to open on the PC ---
  for (const b of $$(".send")) passOn(b, "Send the link", "Phone Backup for your PC", "https://phonebackup.oddlybuilt.in/download");

  // --- Download page: on Linux, how to install the package is open from the start ---
  if (document.documentElement.dataset.on === "linux" && $("#linux-install")) $("#linux-install").open = true;
})();
