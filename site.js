// Mostik's site: the download for the visitor's system first, the latest version from GitHub,
// the screenshot tour and larger screenshots. The pages work without it.
(function () {
  var doc = document.documentElement;
  var ru = doc.lang === "ru";

  // Links to the sections of the former one-page site lead to where those sections are now.
  (function () {
    var moved = { features: "features/", screenshots: "#tour", install: "download/", privacy: "faq/", faq: "faq/" };
    var to = document.getElementById("highlights") && moved[location.hash.slice(1)];
    if (to) location.replace(to);
  })();

  // The download for the visitor's system goes first and is highlighted.
  (function () {
    var ua = navigator.userAgent;
    var p = (navigator.userAgentData && navigator.userAgentData.platform) || navigator.platform || "";
    var os = null;
    if (/Android|iPhone|iPad|iPod/i.test(ua)) return;
    if (/Win/i.test(p) || /Windows/i.test(ua)) os = "windows";
    else if (/Mac/i.test(p) || /Mac OS X/i.test(ua)) os = "macos";
    else if (/Linux|X11/i.test(p) || /Linux|X11/i.test(ua)) os = "linux";
    if (!os) return;
    document.querySelectorAll('.dl[data-os="' + os + '"]').forEach(function (a) {
      a.classList.add("primary");
      a.parentNode.classList.add("primary-item");
    });
    document.querySelectorAll('.builds tr[data-os="' + os + '"]').forEach(function (tr) { tr.classList.add("mine"); });
  })();

  // The pages know the latest release as of their build: a newer one takes its place. Kept for an hour.
  (function () {
    var spots = document.querySelectorAll("[data-version]");
    if (!spots.length || !window.fetch) return;
    var key = "mostik.latest";
    function show(r) {
      var date = new Date(r.at);
      var when = date.toLocaleDateString(ru ? "ru-RU" : "en-GB", { day: "numeric", month: "long", year: "numeric" });
      var text = (ru ? "Версия " : "Version ") + r.tag.replace(/^v/, "") + (ru ? " от " : ", ") + when;
      spots.forEach(function (s) { s.textContent = text; });
    }
    try {
      var kept = JSON.parse(sessionStorage.getItem(key) || "null");
      if (kept && Date.now() - kept.got < 3600e3) return show(kept);
    } catch (e) {}
    // After the page itself.
    window.addEventListener("load", function () { ask(); });
    function ask() { fetch("https://api.github.com/repos/mostik-dev/Mostik/releases/latest", { headers: { Accept: "application/vnd.github+json" } })
      .then(function (r) { return r.ok ? r.json() : Promise.reject(r.status); })
      .then(function (j) {
        if (!j.tag_name || !j.published_at) return;
        var r = { tag: j.tag_name, at: j.published_at, got: Date.now() };
        try { sessionStorage.setItem(key, JSON.stringify(r)); } catch (e) {}
        show(r);
      })
      .catch(function () {}); }
  })();

  // The tour: its sections one at a time, chosen by tabs made of their names; arrows move between the tabs.
  document.querySelectorAll("[data-tour]").forEach(function (tour) {
    var panels = Array.prototype.slice.call(tour.children);
    var list = document.createElement("div");
    list.className = "tabs";
    list.setAttribute("role", "tablist");
    list.setAttribute("aria-label", tour.dataset.tour);
    var tabs = panels.map(function (panel) {
      var tab = document.createElement("button");
      tab.type = "button";
      tab.id = "tab-" + panel.id;
      tab.textContent = panel.dataset.tab;
      tab.setAttribute("role", "tab");
      tab.setAttribute("aria-controls", panel.id);
      panel.setAttribute("role", "tabpanel");
      panel.setAttribute("aria-labelledby", tab.id);
      list.appendChild(tab);
      return tab;
    });
    function pick(n, focus) {
      tabs.forEach(function (tab, i) {
        tab.setAttribute("aria-selected", i === n ? "true" : "false");
        tab.tabIndex = i === n ? 0 : -1;
        panels[i].hidden = i !== n;
      });
      if (focus) tabs[n].focus();
    }
    tabs.forEach(function (tab, i) {
      tab.addEventListener("click", function () { pick(i, false); });
      tab.addEventListener("keydown", function (e) {
        var next = { ArrowRight: i + 1, ArrowLeft: i - 1, Home: 0, End: tabs.length - 1 }[e.key];
        if (next === undefined) return;
        e.preventDefault();
        pick((next + tabs.length) % tabs.length, true);
      });
    });
    pick(0, false);
    tour.insertBefore(list, tour.firstChild);
    tour.classList.add("ready");
  });

  // A screenshot opens larger over the page; Esc or a click closes it.
  if (typeof HTMLDialogElement === "function") {
    var box = document.createElement("dialog");
    box.className = "lightbox";
    box.innerHTML = '<button type="button" aria-label="' + (ru ? "Закрыть" : "Close") + '">×</button><img alt=""><p></p>';
    document.body.appendChild(box);
    var img = box.querySelector("img");
    var cap = box.querySelector("p");
    box.addEventListener("click", function () { box.close(); });
    box.addEventListener("close", function () { img.removeAttribute("src"); });
    document.addEventListener("click", function (e) {
      var a = e.target.closest && e.target.closest("a.zoom");
      if (!a || e.ctrlKey || e.metaKey || e.shiftKey || e.button) return;
      e.preventDefault();
      var small = a.querySelector("img");
      img.src = a.href;
      img.alt = small ? small.alt : "";
      cap.textContent = small ? small.alt : "";
      box.showModal();
    });
  }
})();
