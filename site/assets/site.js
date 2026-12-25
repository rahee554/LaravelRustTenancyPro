// TenancyPro documentation site. Every page works without this file; it adds search, copy
// buttons, the colour switch, the phone menu and the mark on the section you are reading.
(function () {
  "use strict";
  var root = document.documentElement;
  var base = root.dataset.root || ""; // path from this page to the root of the site
  var $ = function (sel, from) { return (from || document).querySelector(sel); };
  var all = function (sel, from) { return Array.prototype.slice.call((from || document).querySelectorAll(sel)); };
  function el(tag, attrs, text) {
    var node = document.createElement(tag);
    Object.keys(attrs || {}).forEach(function (k) { node.setAttribute(k, attrs[k]); });
    if (text) node.textContent = text;
    return node;
  }

  // Links name index.html so that they work from a folder on disk. A web server does not need it.
  if (/^http/.test(location.protocol) && /\/index\.html$/.test(location.pathname)) {
    history.replaceState(null, "", location.pathname.replace(/index\.html$/, "") + location.search + location.hash);
  }

  // Phone menu. Without JavaScript the button is a link to the page list at the end.
  var menu = $(".menu"), side = $(".frame .side");
  if (menu && side) {
    menu.setAttribute("role", "button");
    menu.setAttribute("aria-expanded", "false");
    menu.setAttribute("aria-controls", "nav");
    var toggle = function (open) {
      side.classList.toggle("open", open);
      menu.setAttribute("aria-expanded", String(open));
    };
    menu.addEventListener("click", function (e) {
      e.preventDefault();
      toggle(!side.classList.contains("open"));
      window.scrollTo(0, 0);
    });
    menu.addEventListener("keydown", function (e) { if (e.key === " ") { e.preventDefault(); menu.click(); } });
    side.addEventListener("click", function (e) { if (e.target.closest("a")) toggle(false); });
    document.addEventListener("keydown", function (e) {
      if (e.key === "Escape" && side.classList.contains("open")) { toggle(false); menu.focus(); }
    });
  }

  // Colour switch
  var tools = $(".tools");
  function dark() {
    return root.dataset.theme ? root.dataset.theme === "dark" : matchMedia("(prefers-color-scheme: dark)").matches;
  }
  if (tools) {
    var theme = el("button", { type: "button", class: "tool" });
    var icon = '<svg width="18" height="18" viewBox="0 0 18 18" aria-hidden="true"><circle cx="9" cy="9" r="7.25" fill="none" stroke="currentColor" stroke-width="1.5"/><path d="M9 1.75a7.25 7.25 0 0 1 0 14.5z" fill="currentColor"/></svg>';
    var paint = function () { theme.innerHTML = icon + '<span class="word">' + (dark() ? "Light" : "Dark") + "</span>"; };
    theme.addEventListener("click", function () {
      root.dataset.theme = dark() ? "light" : "dark";
      try { localStorage.setItem("tenancypro-theme", root.dataset.theme); } catch (e) { /* storage is off */ }
      paint();
    });
    matchMedia("(prefers-color-scheme: dark)").addEventListener("change", paint);
    paint();
    tools.insertBefore(theme, $(".menu", tools));
  }

  // Copy buttons
  all(".code").forEach(function (box) {
    var button = el("button", { type: "button", class: "copy" }, "Copy");
    var done = function (text) {
      button.textContent = text;
      setTimeout(function () { button.textContent = "Copy"; }, 1800);
    };
    button.addEventListener("click", function () {
      var text = $("code", box).textContent.replace(/\n$/, "");
      var old = function () {
        var area = el("textarea", { readonly: "", style: "position:fixed;opacity:0" });
        area.value = text; document.body.appendChild(area); area.select();
        var ok = document.execCommand("copy");
        area.remove(); button.focus();
        done(ok ? "Copied" : "Press Ctrl+C");
      };
      if (navigator.clipboard && window.isSecureContext) {
        navigator.clipboard.writeText(text).then(function () { done("Copied"); }, old);
      } else { old(); }
    });
    box.appendChild(button);
  });

  // Code and tables that are wider than the page can be scrolled with the keyboard.
  var reach = function () {
    all(".code pre, .scroll").forEach(function (box) {
      if (box.scrollWidth > box.clientWidth) box.tabIndex = 0; else box.removeAttribute("tabindex");
    });
  };
  reach();
  addEventListener("load", reach);
  addEventListener("resize", reach);

  // Mark the section being read
  var links = all('.side ul ul a[href^="#"]');
  if (links.length) {
    var heads = links.map(function (a) { return document.getElementById(a.hash.slice(1)); });
    var mark = function () {
      var at = -1;
      heads.forEach(function (h, i) { if (h && h.getBoundingClientRect().top < 130) at = i; });
      if (scrollY > 0 && innerHeight + scrollY >= document.body.scrollHeight - 4) at = links.length - 1;
      links.forEach(function (a, i) {
        a.classList.toggle("here", i === at);
        if (i === at) a.setAttribute("aria-current", "location"); else a.removeAttribute("aria-current");
      });
    };
    var waiting = false;
    addEventListener("scroll", function () {
      if (waiting) return;
      waiting = true;
      requestAnimationFrame(function () { waiting = false; mark(); });
    }, { passive: true });
    mark();
  }

  // Search. The index is a script, not a fetch, so it also works from a folder on disk.
  if (!tools || typeof HTMLDialogElement !== "function") return;
  var open = el("button", { type: "button", class: "tool", "aria-keyshortcuts": "/" });
  open.innerHTML = '<svg width="16" height="16" viewBox="0 0 16 16" aria-hidden="true"><circle cx="6.75" cy="6.75" r="5" fill="none" stroke="currentColor" stroke-width="1.6"/><path d="M10.5 10.5 15 15" stroke="currentColor" stroke-width="1.8"/></svg><span class="word">Search</span><kbd aria-hidden="true">/</kbd>';
  tools.insertBefore(open, tools.firstChild);

  var box = el("dialog", { class: "search", "aria-label": "Search the documentation" });
  box.innerHTML = '<form method="dialog"><input type="search" autocomplete="off" spellcheck="false" placeholder="A command, a setting or a question" aria-label="Search the documentation"><button type="button" class="tool">Close</button></form><p class="say" role="status"></p><ul class="hits"></ul>';
  document.body.appendChild(box);
  var input = $("input", box), hits = $(".hits", box), say = $(".say", box);

  function load(then) {
    if (window.TENANCY_SEARCH) return then();
    var script = el("script", { src: base + "assets/search.js" });
    script.onload = then;
    script.onerror = function () { say.textContent = "The search index could not be loaded. Use the page list instead."; };
    document.head.appendChild(script);
  }
  function words(text) { return text.toLowerCase().split(/[^a-z0-9_:-]+/).filter(Boolean); }
  function paintWords(node, text, terms) {
    text.split(new RegExp("(" + terms.join("|") + ")", "i")).forEach(function (part, i) {
      node.appendChild(i % 2 ? el("mark", {}, part) : document.createTextNode(part));
    });
  }
  function show() {
    var terms = words(input.value);
    hits.textContent = "";
    if (!terms.length) { say.textContent = "Type a word. The arrow keys move through the results."; return; }
    if (!window.TENANCY_SEARCH) return;
    var found = [];
    window.TENANCY_SEARCH.forEach(function (row) { // [address, page, section, text]
      var page = row[1].toLowerCase(), head = row[2].toLowerCase(), text = row[3].toLowerCase(), score = 0;
      for (var i = 0; i < terms.length; i++) {
        var t = terms[i], s = 0;
        if (words(head).indexOf(t) >= 0) s += 12; else if (head.indexOf(t) >= 0) s += 8;
        if (page.indexOf(t) >= 0) s += 4;
        if (text.indexOf(t) >= 0) s += 1 + Math.min(3, text.split(t).length - 2);
        if (!s) return;
        score += s;
      }
      found.push([score, row]);
    });
    found.sort(function (a, b) { return b[0] - a[0]; });
    say.textContent = found.length ? found.length + (found.length === 1 ? " result" : " results") + (found.length > 20 ? ", the best 20 are shown" : "")
      : "Nothing found for “" + input.value.trim() + "”. Try one word, such as restore or resolver.";
    found.slice(0, 20).forEach(function (f) {
      var row = f[1], item = el("li"), link = el("a", { href: base + row[0] });
      var name = el("b");
      paintWords(name, row[2] ? row[1] + ": " + row[2] : row[1], terms);
      link.appendChild(name);
      var at = row[3].toLowerCase().indexOf(terms[0]), from = Math.max(0, at - 50);
      if (from) from = row[3].indexOf(" ", from) + 1;
      var cut = el("span");
      paintWords(cut, (from ? "… " : "") + row[3].slice(from, from + 150) + (row[3].length > from + 150 ? " …" : ""), terms);
      link.appendChild(cut); item.appendChild(link); hits.appendChild(item);
    });
  }
  function start() { if (!box.open) { box.showModal(); input.select(); load(show); } }
  open.addEventListener("click", start);
  input.addEventListener("input", show);
  $("button", box).addEventListener("click", function () { box.close(); });
  $("form", box).addEventListener("submit", function (e) {
    e.preventDefault();
    var first = $("a", hits);
    if (first) first.click();
  });
  hits.addEventListener("click", function (e) { if (e.target.closest("a")) box.close(); });
  box.addEventListener("click", function (e) { if (e.target === box) box.close(); });
  box.addEventListener("keydown", function (e) {
    if (e.key === "Escape") { e.preventDefault(); box.close(); return; } // else it only empties the field
    if (e.key !== "ArrowDown" && e.key !== "ArrowUp") return;
    var list = [input].concat(all("a", hits)), at = list.indexOf(document.activeElement);
    var next = list[at + (e.key === "ArrowDown" ? 1 : -1)];
    if (next) { e.preventDefault(); next.focus(); }
  });
  document.addEventListener("keydown", function (e) {
    var on = document.activeElement;
    var typing = /^(INPUT|TEXTAREA|SELECT)$/.test(on.tagName) && on.type !== "radio" && (on !== input || box.open);
    if ((e.key === "/" && !typing && !e.ctrlKey && !e.metaKey && !e.altKey) || (e.key === "k" && (e.ctrlKey || e.metaKey))) {
      e.preventDefault(); start();
    }
  });
})();
