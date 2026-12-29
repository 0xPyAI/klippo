// Runs in the extension's isolated world. Keep only a small, per-document
// index of playlist requests. Never buffer browsing history or response bodies.
function observePlayerResources(notify) {
  const recent = new Map();
  const declared = new Set();
  const MAX_ENTRIES = 32;
  const MAX_AGE = 120000;
  let observer;
  let currentPage = location.href;
  let active = true;
  let queued = false;

  function prune() {
    if (currentPage !== location.href) {
      recent.clear();
      declared.clear();
      currentPage = location.href;
    }
    const cutoff = Date.now() - MAX_AGE;
    for (const [key, record] of recent) if (record.time < cutoff) recent.delete(key);
  }

  function remember(entries, initial) {
    if (!active) return;
    prune();
    let changed = false;
    for (const entry of entries) {
      if (!entry || typeof entry.name !== "string" || entry.name.length > 8192 ||
          !["fetch", "xmlhttprequest", "video", "audio", "link"].includes(entry.initiatorType)) continue;
      const { name, initiatorType, responseStatus, startTime } = entry;
      const previous = recent.get(name)?.entry;
      if (previous && startTime != null && previous.startTime > startTime) continue;
      const contentType = mediaMime(entry.contentType);
      if (!previous && !declared.has(name) && !resourcePlaylistKind(name, contentType)) continue;
      if (!playerAddress(name)) continue;
      // Keep failures too. A later 403 must supersede a buffered 200.
      recent.delete(name);
      recent.set(name, { entry: { name, initiatorType, responseStatus, startTime, contentType }, time: Date.now() });
      if (recent.size > MAX_ENTRIES) recent.delete(recent.keys().next().value);
      changed = true;
    }
    if (changed && !initial && !queued) {
      queued = true;
      requestAnimationFrame(() => {
        queued = false;
        if (active) notify();
      });
    }
  }

  function start() {
    active = true;
    // Some engines can only provide a snapshot. Retain playlist candidates
    // from before the observer attached even on a busy, restored tab.
    remember(performance.getEntriesByType?.("resource")?.slice(-1024) || [], true);
    if (typeof PerformanceObserver !== "function") return;
    try {
      observer = new PerformanceObserver(list => remember(list.getEntries(), false));
      observer.observe({ type: "resource", buffered: true });
    } catch {
      try { observer?.observe({ entryTypes: ["resource"] }); } catch {}
    }
  }

  function stop() {
    active = false;
    observer?.disconnect();
    observer = null;
    recent.clear();
    declared.clear();
  }

  window.addEventListener("pagehide", stop);
  window.addEventListener("pageshow", e => { if (e.persisted && !active) start(); });
  start();
  return {
    latest(url, watch = false) {
      prune();
      if (watch && url.length <= 8192) {
        declared.add(url);
        if (declared.size > MAX_ENTRIES) declared.delete(declared.values().next().value);
      }
      const buffered = performance.getEntriesByName(url, "resource").at(-1);
      const indexed = recent.get(url)?.entry;
      if (!indexed || (buffered && buffered.startTime > indexed.startTime)) return buffered;
      return indexed;
    },
    playlists() {
      if (!observer) remember(performance.getEntriesByType("resource").slice(-256), true);
      prune();
      return Array.from(recent.values(), info => info.entry);
    },
  };
}

// Called only for the toolbar's Show media view. Metadata is a hint, never
// a reason to request a URL in the background or start a download.
function pageVideoHints() {
  const hints = new Map();
  const base = document.baseURI || location.href;
  function add(value, type = "") {
    if (typeof value !== "string" || typeof type !== "string" || !value.trim() ||
        value.length > 8192 || hints.size >= 8) return;
    const url = playerAddress(value, base);
    if (!url || url === mediaAddress(location.href) || hints.has(url)) return;
    const kind = pageVideoKind(url, type);
    if (kind) hints.set(url, { url, kind, mime: mediaMime(type).slice(0, 120) });
  }
  let meta;
  const elements = document.querySelectorAll('meta[property^="og:video" i], meta[name^="og:video" i], meta[name^="twitter:player:stream" i], meta[property^="twitter:player:stream" i]');
  for (let i = 0; i < Math.min(elements.length, 64); i++) {
    const el = elements[i];
    const name = (el.getAttribute("property") || el.getAttribute("name") || "").toLowerCase();
    const value = el.getAttribute("content");
    if (["og:video", "og:video:url", "og:video:secure_url", "twitter:player:stream"].includes(name)) {
      if (meta) add(meta.url, meta.type);
      meta = { url: value };
    } else if (meta && ["og:video:type", "twitter:player:stream:content_type"].includes(name)) meta.type = value;
  }
  if (meta) add(meta.url, meta.type);

  let nodes = 0;
  function visit(data, depth = 0) {
    if (!data || typeof data !== "object" || depth > 8 || nodes++ >= 256 || hints.size >= 8) return;
    if (Array.isArray(data)) {
      for (const child of data.slice(0, 64)) visit(child, depth + 1);
      return;
    }
    const types = Array.isArray(data["@type"]) ? data["@type"] : [data["@type"]];
    if (types.some(t => typeof t === "string" && /^(?:https?:\/\/schema\.org\/)?VideoObject$/i.test(t))) {
      for (const url of [data.contentUrl].flat().slice(0, 8)) add(url, data.encodingFormat);
    }
    for (const field of ["@graph", "video", "itemListElement", "item", "mainEntity", "hasPart", "encoding"]) {
      visit(data[field], depth + 1);
    }
  }
  let remaining = 512 * 1024;
  const scripts = document.querySelectorAll('script[type="application/ld+json" i]');
  for (let i = 0; i < Math.min(scripts.length, 24) && hints.size < 8; i++) {
    const text = scripts[i].textContent;
    if (!text || text.length > remaining) continue;
    remaining -= text.length;
    try { visit(JSON.parse(text)); } catch {}
  }
  return [...hints.values()];
}

// A same-document notification is only a candidate. Check the browser's
// own resource history or let the worker require its matching frame record.
function listenForPlaylists(resources, submit) {
  let start = 0, count = 0;
  window.addEventListener("klippo-playlist-response", event => {
    if (event.target !== window || typeof event.detail !== "string" || event.detail.length > 1024 * 1024) return;
    if (Date.now() - start > 5000) { start = Date.now(); count = 0; }
    if (++count > 32) return;
    let data;
    try { data = JSON.parse(event.detail); } catch { return; }
    if (!data || typeof data.url !== "string" || typeof data.request !== "string" ||
        typeof data.text !== "string" || data.text.length > 512 * 1024 || !playlistSignature(data.text)) return;
    const url = playerAddress(data.url);
    const request = playerAddress(data.request);
    if (!url || !request || url !== data.url || request !== data.request || mediaPart(url, "")) return;
    const entry = resources.latest(request);
    if (entry && (entry.responseStatus >= 300 || notMedia(mediaMime(entry.contentType)))) return;
    const observed = !!entry && ["xmlhttprequest", "fetch"].includes(entry.initiatorType);
    submit({ type: "player-playlist", url, request, text: data.text, observed });
  }, true);
}
