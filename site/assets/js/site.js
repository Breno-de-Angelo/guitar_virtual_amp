// Download page behavior: the visitor's system, the latest release, the language and the
// two tab lists. Without JavaScript the page still works: every download link points at
// GitHub's "latest release" URL and the Install button scrolls to the install section.
"use strict";

(function () {
  const REPO = "Breno-de-Angelo/guitar_virtual_amp";
  const LATEST = `https://github.com/${REPO}/releases/latest/download/`;
  const API = `https://api.github.com/repos/${REPO}/releases/latest`;
  // Release asset names, as .github/workflows/release.yml uploads them.
  const ASSETS = {
    windows: "guitar-virtual-amp-windows-x64-setup.exe",
    macos: "guitar-virtual-amp-macos-universal.dmg",
    linux: "guitar-virtual-amp-linux-x86_64.AppImage",
    deb: "guitar-virtual-amp-linux-amd64.deb",
    android: "guitar-virtual-amp-android.apk",
  };
  const OS_NAMES = { windows: "Windows", macos: "macOS", linux: "Linux", android: "Android" };
  const CACHE_KEY = "gva-release";
  const CACHE_MS = 30 * 60 * 1000;

  const I18N = window.GVA_I18N || { pt: {}, runtime: {} };
  const $ = (sel, root = document) => root.querySelector(sel);
  const $$ = (sel, root = document) => Array.from(root.querySelectorAll(sel));

  const state = { os: detectOS(), lang: "en", release: undefined };

  // ---- system ---------------------------------------------------------------------

  function detectOS() {
    const ua = navigator.userAgent || "";
    const platform = (navigator.userAgentData && navigator.userAgentData.platform) || navigator.platform || "";
    if (/android/i.test(ua)) return "android";
    if (/iphone|ipad|ipod/i.test(ua)) return "ios";
    // iPadOS asks for desktop pages and reports a Mac with a touch screen.
    if (/mac/i.test(platform) && navigator.maxTouchPoints > 1) return "ios";
    if (/win/i.test(platform) || /windows/i.test(ua)) return "windows";
    if (/mac/i.test(platform) || /mac os x/i.test(ua)) return "macos";
    if (/linux|x11|cros/i.test(platform + " " + ua)) return "linux";
    return "unknown";
  }

  // ---- language -------------------------------------------------------------------

  function initialLang() {
    const saved = safeStorage(() => localStorage.getItem("gva-lang"));
    if (saved === "en" || saved === "pt") return saved;
    const fromUrl = new URLSearchParams(location.search).get("lang");
    if (fromUrl === "en" || fromUrl === "pt") return fromUrl;
    const langs = navigator.languages && navigator.languages.length ? navigator.languages : [navigator.language || "en"];
    return langs.some((l) => /^pt\b/i.test(l)) ? "pt" : "en";
  }

  // English lives in the HTML; it's read once so switching back restores it.
  const english = new Map();

  function setLang(lang) {
    state.lang = lang;
    document.documentElement.lang = lang === "pt" ? "pt-BR" : "en";
    const pt = I18N.pt || {};
    for (const el of $$("[data-i18n], [data-i18n-html]")) {
      const key = el.dataset.i18n || el.dataset.i18nHtml;
      const html = "i18nHtml" in el.dataset;
      if (!english.has(el)) english.set(el, html ? el.innerHTML : el.textContent);
      const text = lang === "pt" && pt[key] ? pt[key] : english.get(el);
      // Only strings from i18n.js or the page itself are ever written as HTML.
      if (html) el.innerHTML = text;
      else el.textContent = text;
    }
    for (const el of $$("[data-i18n-attr]")) {
      for (const pair of el.dataset.i18nAttr.split(";")) {
        const [attr, key] = pair.split(":");
        const store = `${attr}@`;
        if (!english.has(el)) english.set(el, {});
        const saved = english.get(el);
        if (!(store in saved)) saved[store] = el.getAttribute(attr);
        el.setAttribute(attr, lang === "pt" && pt[key] ? pt[key] : saved[store]);
      }
    }
    if (!english.has(document)) {
      english.set(document, {
        title: document.title,
        description: $('meta[name="description"]').getAttribute("content"),
      });
    }
    const page = english.get(document);
    document.title = lang === "pt" && pt.pageTitle ? pt.pageTitle : page.title;
    $('meta[name="description"]').setAttribute("content", lang === "pt" && pt.pageDescription ? pt.pageDescription : page.description);
    // Screenshots in the page's language.
    for (const el of $$("img[src*='/screens/'], source[srcset*='/screens/']")) {
      for (const attr of ["src", "srcset"]) {
        const value = el.getAttribute(attr);
        if (value) el.setAttribute(attr, value.replace(/\/screens\/(en|pt)\//g, `/screens/${lang}/`));
      }
    }
    for (const button of $$(".lang button")) {
      button.setAttribute("aria-pressed", String(button.dataset.lang === lang));
    }
    renderRelease();
  }

  function t() {
    return (I18N.runtime && I18N.runtime[state.lang]) || I18N.runtime.en;
  }

  // ---- latest release -------------------------------------------------------------

  async function loadRelease() {
    const cached = safeStorage(() => JSON.parse(sessionStorage.getItem(CACHE_KEY) || "null"));
    if (cached && Date.now() - cached.at < CACHE_MS) return cached.release;
    let release;
    try {
      const response = await fetch(API, { headers: { Accept: "application/vnd.github+json" } });
      if (response.status === 404) {
        release = null; // No release published yet.
      } else if (!response.ok) {
        return undefined; // Rate limit or outage: keep the plain links.
      } else {
        const data = await response.json();
        release = {
          version: String(data.tag_name || "").replace(/^v/, ""),
          date: data.published_at,
          url: data.html_url,
          assets: Object.fromEntries(
            (data.assets || []).map((a) => [a.name, { url: a.browser_download_url, size: a.size }]),
          ),
        };
      }
    } catch (_) {
      return undefined;
    }
    safeStorage(() => sessionStorage.setItem(CACHE_KEY, JSON.stringify({ at: Date.now(), release })));
    return release;
  }

  function formatSize(bytes) {
    const mb = bytes / (1024 * 1024);
    return `${mb.toLocaleString(state.lang === "pt" ? "pt-BR" : "en", { maximumFractionDigits: mb < 10 ? 1 : 0 })} MB`;
  }

  function formatDate(iso) {
    try {
      return new Date(iso).toLocaleDateString(state.lang === "pt" ? "pt-BR" : "en", { year: "numeric", month: "long", day: "numeric" });
    } catch (_) {
      return iso.slice(0, 10);
    }
  }

  function renderRelease() {
    const strings = t();
    const release = state.release;
    const notice = $("#release-notice");

    // The download buttons in the install section.
    for (const link of $$("[data-asset]")) {
      const name = ASSETS[link.dataset.asset];
      const asset = release && release.assets[name];
      const size = $(".size", link);
      link.href = asset ? asset.url : LATEST + name;
      link.removeAttribute("aria-disabled");
      if (size) size.textContent = asset ? `· ${formatSize(asset.size)}` : "";
      if (release === null || (release && !asset)) {
        link.setAttribute("aria-disabled", "true");
        link.tabIndex = -1;
        if (size) size.textContent = release ? `· ${strings.missing}` : "";
      } else {
        link.removeAttribute("tabindex");
      }
    }

    // The hero's Install button: the detected system's file.
    const os = ["windows", "macos", "linux", "android"].includes(state.os) ? state.os : null;
    const button = $("#install-now");
    const label = $("#install-label");
    const meta = $("#install-meta");
    if (os) {
      const name = ASSETS[os];
      const asset = release && release.assets[name];
      const available = release === undefined || Boolean(asset);
      label.textContent = available ? strings.installFor[os] : strings.installNow;
      button.href = available ? (asset ? asset.url : LATEST + name) : "#install";
      button.dataset.os = available ? os : "";
      const parts = [];
      if (release) parts.push(`${strings.version} ${release.version}`);
      if (asset) parts.push(formatSize(asset.size));
      parts.push(release && !asset ? strings.missingOs.replace("{os}", OS_NAMES[os]) : strings.req[os]);
      meta.textContent = parts.join(" · ");
    } else {
      button.href = "#install";
      button.dataset.os = "";
      meta.textContent = "";
    }

    if (release === null) {
      notice.innerHTML = strings.noRelease;
      notice.hidden = false;
      button.href = "#install";
      button.dataset.os = "";
    } else if (state.os === "ios") {
      notice.textContent = strings.ios;
      notice.hidden = false;
    } else {
      notice.hidden = true;
    }

    const line = $("#release-line");
    if (release && line) {
      line.textContent = strings.lineLatest.replace("{version}", release.version).replace("{date}", formatDate(release.date));
    }
  }

  // After a click on Install: the short steps for that system, under the button.
  function showAfterDownload(os) {
    const box = $("#after-download");
    const steps = $(`[data-steps="${os}"]`);
    if (!box || !steps) return;
    $("#after-steps").innerHTML = steps.innerHTML;
    box.hidden = false;
    selectTab($(`#os-${os}`));
  }

  // ---- tabs (WAI-ARIA tabs pattern, automatic activation) -------------------------

  function selectTab(tab) {
    if (!tab) return;
    const list = tab.closest("[role=tablist]");
    for (const other of $$("[role=tab]", list)) {
      const selected = other === tab;
      other.setAttribute("aria-selected", String(selected));
      other.tabIndex = selected ? 0 : -1;
      const panel = document.getElementById(other.getAttribute("aria-controls"));
      if (panel) panel.hidden = !selected;
    }
  }

  function initTabs(list) {
    const tabs = $$("[role=tab]", list);
    list.addEventListener("click", (e) => {
      const tab = e.target.closest("[role=tab]");
      if (tab) selectTab(tab);
    });
    list.addEventListener("keydown", (e) => {
      const i = tabs.indexOf(document.activeElement);
      if (i < 0) return;
      const next = { ArrowRight: i + 1, ArrowLeft: i - 1, Home: 0, End: tabs.length - 1 }[e.key];
      if (next === undefined) return;
      e.preventDefault();
      const tab = tabs[(next + tabs.length) % tabs.length];
      selectTab(tab);
      tab.focus();
    });
  }

  function safeStorage(fn) {
    try {
      return fn();
    } catch (_) {
      return null; // Storage blocked (private mode, cookies off).
    }
  }

  // ---- start ----------------------------------------------------------------------

  for (const list of $$("[role=tablist]")) initTabs(list);
  if (["windows", "macos", "linux", "android"].includes(state.os)) selectTab($(`#os-${state.os}`));

  for (const button of $$(".lang button")) {
    button.addEventListener("click", () => {
      safeStorage(() => localStorage.setItem("gva-lang", button.dataset.lang));
      setLang(button.dataset.lang);
    });
  }

  $("#install-now").addEventListener("click", (e) => {
    const os = e.currentTarget.dataset.os;
    if (os) showAfterDownload(os);
  });

  setLang(initialLang());
  loadRelease().then((release) => {
    state.release = release;
    renderRelease();
  });
})();
