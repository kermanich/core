// Search, a button that copies, and a note on the pages of older versions. Everything else works without it.
(() => {
  const me = document.currentScript, up = me.dataset.up, version = me.dataset.version;
  const h = (tag, set = {}, ...inside) => { const e = Object.assign(document.createElement(tag), set); e.append(...inside); return e; };
  const load = (src) => new Promise((good) => document.head.append(h("script", { src, onload: good, onerror: good })));

  // On a phone the menu begins closed.
  if (matchMedia("(max-width:860px)").matches) document.querySelector(".menu")?.removeAttribute("open");

  for (const b of document.querySelectorAll(".run")) {
    if (!navigator.clipboard) break;
    const copy = h("button", { type: "button", className: "copy", textContent: "Copy" });
    copy.onclick = async () => { await navigator.clipboard.writeText(b.querySelector("code").textContent); copy.textContent = "Copied"; setTimeout(() => (copy.textContent = "Copy"), 1500); };
    b.append(copy);
  }

  const input = h("input", { type: "search", placeholder: "Search", autocomplete: "off" });
  const list = h("ol", { hidden: true }), say = h("p", { hidden: true });
  input.setAttribute("aria-label", "Search the docs");
  say.setAttribute("role", "status");
  const box = h("div", { className: "find" }, input, list, say);
  document.querySelector(".tools").prepend(box);
  input.onfocus = () => { if (!window.docsIndex) load(`${up}search.js`).then(find); };
  const find = () => {
    const words = input.value.toLowerCase().split(/\s+/).filter(Boolean);
    list.replaceChildren(); list.hidden = say.hidden = true;
    if (!words.length || !window.docsIndex) return;
    const hits = [];
    for (const [file, id, title, head, text, door] of window.docsIndex) {
      const t = title.toLowerCase(), k = head.toLowerCase(), x = text.toLowerCase();
      let points = 0;
      for (const w of words) {
        const p = (t.includes(w) ? 4 : 0) + (k.includes(w) ? 6 : 0) + (k.split(/\W+/).includes(w) ? 4 : 0) + (x.includes(w) ? 1 : 0);
        if (!p) { points = 0; break; }
        points += p;
      }
      if (points) hits.push([points, file, id, title, head, text, door]);
    }
    hits.sort((a, b) => b[0] - a[0]);
    for (const [, file, id, title, head, text, door] of hits.slice(0, 20)) {
      const at = Math.max(0, text.toLowerCase().indexOf(words[0]) - 40);
      list.append(h("li", {}, h("a", { href: `${up}${file}#${id}` }, head === title ? title : `${title}: ${head}`, h("small", {}, `${door} · ${text.slice(at, at + 110)}`))));
    }
    list.hidden = !hits.length;
    say.hidden = false;
    say.textContent = hits.length ? "" : "Nothing found. “All pages” lists everything.";
  };
  input.oninput = find;
  box.onkeydown = (e) => {
    const all = [input, ...list.querySelectorAll("a")], i = all.indexOf(document.activeElement);
    if (e.key === "Escape") { list.hidden = say.hidden = true; input.focus(); }
    if (e.key === "ArrowDown" || e.key === "ArrowUp") { e.preventDefault(); all[(i + (e.key === "ArrowDown" ? 1 : all.length - 1)) % all.length].focus(); }
    if (e.key === "Enter" && i === 0) all[1]?.click();
  };
  document.addEventListener("click", (e) => { if (!box.contains(e.target)) list.hidden = say.hidden = true; });
  document.addEventListener("keydown", (e) => { if (e.key === "/" && !/INPUT|TEXTAREA/.test(document.activeElement.tagName)) { e.preventDefault(); input.focus(); } });

  if (version !== "next") load(`${up}../versions.js`).then(() => {
    if (window.docsNewest && window.docsNewest !== version && window.docsNewest !== "next")
      document.body.prepend(h("p", { className: "older" }, h("span", { className: "in" }, `This is about version ${version}. `, h("a", { href: `${up}../index.html` }, `The newest is ${window.docsNewest}.`))));
  });
})();
