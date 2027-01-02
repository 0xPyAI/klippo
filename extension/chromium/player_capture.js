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
const previewFrames = new WeakMap();
// Use pixels the page already loaded. No poster fetches, tab screenshots,
// remote image URLs, or persistent thumbnail storage.
function playerPreview(node, identity) {
  if (!node || !identity || node.mediaKeys || node.srcObject || node.readyState < 2) return "";
  const cached = previewFrames.get(node);
  if (cached?.identity === identity && Date.now() - cached.time < 30000) return cached.preview;
  const width = node.videoWidth || node.naturalWidth, height = node.videoHeight || node.naturalHeight;
  if (!width || !height) return "";
  let preview = "";
  try {
    const canvas = document.createElement("canvas");
    canvas.width = 144;
    canvas.height = 81;
    const scale = Math.max(144 / width, 81 / height);
    canvas.getContext("2d").drawImage(node, (144 - width * scale) / 2, (81 - height * scale) / 2, width * scale, height * scale);
    const jpeg = canvas.toDataURL("image/jpeg", 0.66);
    if (jpeg.length <= 12000) preview = jpeg;
  } catch {} // Cross-origin pixels are unavailable. Keep the format icon.
  previewFrames.set(node, { identity, preview, time: Date.now() });
  return preview;
}

function pageVideoHints(previews = false) {
  const hints = new Map(), recent = new Set();
  const base = document.baseURI || location.href;
  const pictures = new Map();
  let budget = 96000;
  if (previews) {
    const images = document.images;
    for (let i = 0; i < Math.min(images?.length || 0, 160); i++) {
      const image = images[i];
      if (image.complete && image.naturalWidth) pictures.set(image.currentSrc || image.src, image);
    }
  }
  function add(value, type = "", companion, fullBytes, inline, choices, fields, player) {
    if (typeof value !== "string" || typeof type !== "string" || !value.trim() ||
        value.length > 8192 || hints.size >= PAGE_VIDEO_LIMIT && !fields?.recent || /^\s*(?:["'{\[<]|%7b|%5b|%22)/i.test(value)) return;
    const url = playerAddress(value, base);
    if (!url || url === mediaAddress(location.href)) return;
    const kind = pageVideoKind(url, type);
    if (!kind) return;
    if (fields?.recent === true) recent.add(url);
    const before = hints.get(url);
    const info = videoInfo({ title: fields?.title, height: fields?.height });
    if (previews && budget > 0 && !before?.preview) {
      const poster = typeof fields?.poster === "string" && fields.poster.length <= 8192 && playerAddress(fields.poster, base);
      const frame = player && playerAddress(player.currentSrc, base) === url && playerPreview(player, url);
      const preview = frame || poster && playerPreview(pictures.get(poster), poster);
      if (preview && preview.length <= budget) {
        info.preview = preview;
        budget -= preview.length;
      }
    }
    if (before && !companion && !inline && !choices) {
      Object.assign(before, info);
      return;
    }
    const dashFile = kind === "file" && inline === true;
    const audio = (kind === "hls" || dashFile) && typeof companion === "string" && companion.length <= 8192 && playerAddress(companion, base);
    if (companion && (!audio || audio === url)) return;
    const bounded = kind === "file" && Number.isSafeInteger(fullBytes) && fullBytes > 0;
    const audioChoices = (dashFile || kind === "hls") && Array.isArray(choices) && choices.length > 1 && choices.slice(0, 16);
    hints.set(url, { ...videoInfo(before), ...info, url, kind, mime: mediaMime(type).slice(0, 120), ...(audio && { audio }), ...(bounded && { fullBytes }),
      ...(dashFile && { dashFile }), ...(audioChoices && { audioChoices }) });
  }
  let meta;
  const pageInfo = {};
  const labels = document.querySelectorAll('meta[property="og:title" i], meta[property="og:image" i], meta[name="twitter:title" i], meta[name="twitter:image" i]');
  for (let i = 0; i < Math.min(labels.length, 16); i++) {
    const el = labels[i], name = el.getAttribute("property") || el.getAttribute("name") || "";
    if (/^(?:og|twitter):title$/i.test(name)) pageInfo.title = el.getAttribute("content");
    if (/^(?:og|twitter):image$/i.test(name)) pageInfo.poster = el.getAttribute("content");
  }
  const elements = document.querySelectorAll('meta[property^="og:video" i], meta[name^="og:video" i], meta[name^="twitter:player:stream" i], meta[property^="twitter:player:stream" i]');
  for (let i = 0; i < Math.min(elements.length, 64); i++) {
    const el = elements[i];
    const name = (el.getAttribute("property") || el.getAttribute("name") || "").toLowerCase();
    const value = el.getAttribute("content");
    if (["og:video", "og:video:url", "og:video:secure_url", "twitter:player:stream"].includes(name)) {
      if (meta) add(meta.url, meta.type, null, null, false, null, meta);
      meta = { ...pageInfo, url: value };
    } else if (meta && ["og:video:type", "twitter:player:stream:content_type"].includes(name)) meta.type = value;
    else if (meta && name === "og:video:height") meta.height = value;
  }
  if (meta) add(meta.url, meta.type, null, null, false, null, meta);

  // Only explicit video preloads and VideoObject microdata qualify.
  // Never borrow an image, author or unrelated nested object's address.
  const links = document.querySelectorAll('link[rel~="preload" i][as="video" i][href]');
  for (let i = 0; i < Math.min(links.length, 32); i++) {
    add(links[i].getAttribute("href"), links[i].getAttribute("type") || "");
  }
  // An embed, download anchor or alternate link must explicitly declare
  // video or a streaming playlist. Generic links and objects stay out.
  const embeds = document.querySelectorAll('object[data][type], embed[src][type], a[download][href][type], link[rel~="alternate" i][href][type], link[rel~="preload" i][as="fetch" i][href][type]');
  for (let i = 0; i < Math.min(embeds.length, 48); i++) {
    const el = embeds[i], mime = mediaMime(el.getAttribute("type"));
    if (el.closest?.("[data-drm], [data-license-url], [data-encrypted]") ||
        !/^video\//.test(mime) && !HLS_MIMES.has(mime) && !/^application\/(?:dash\+xml|vnd\.ms-sstr\+xml)$/.test(mime)) continue;
    add(el.getAttribute(el.localName === "object" ? "data" : el.localName === "embed" ? "src" : "href"), mime);
  }
  const fields = document.querySelectorAll('[itemprop~="contentUrl" i]');
  for (let i = 0; i < Math.min(fields.length, 64); i++) {
    const field = fields[i];
    const scope = field.closest?.("[itemscope]");
    if (!scope || !/(?:^|\s)https?:\/\/schema\.org\/VideoObject(?:\s|$)/i.test(scope.getAttribute("itemtype") || "")) continue;
    const format = scope.querySelector('[itemprop~="encodingFormat" i]');
    const type = format?.closest("[itemscope]") === scope ? format.getAttribute("content") || format.textContent : "";
    add(field.getAttribute("content") || field.getAttribute("href") || field.getAttribute("src") || field.textContent,
      field.getAttribute("type") || type || "");
  }

  // Query explicit player elements, never arbitrary data-src attributes
  // (image lazy-loaders and analytics pixels use the same name).
  const players = document.querySelectorAll("video, video > source, video-js, hls-video, dash-video, media-player, video-player");
  for (let i = 0; i < Math.min(players.length, 64); i++) {
    const el = players[i];
    if (el.mediaKeys || el.closest?.("[data-drm], [data-license-url], [data-encrypted]")) continue;
    const player = el.localName === "source" ? el.parentElement : el;
    const info = { title: el.getAttribute("title") || player?.getAttribute("aria-label") || player?.getAttribute("title"),
      height: el.getAttribute("height") || player?.videoHeight, poster: player?.getAttribute("poster") };
    const declared = el.getAttribute("type") || (el.localName === "hls-video" ? manifestMime("hls") :
      el.localName === "dash-video" ? manifestMime("dash") : "");
    for (const key of ["src", "data-src", "data-lazy-src", "data-original", "data-video-src", "data-video-url", "data-stream-url", "data-file", "data-source"]) {
      add(el.getAttribute(key), declared, null, null, false, null, info, player);
    }
    for (const [key, mime] of [["data-hls", manifestMime("hls")], ["data-hls-url", manifestMime("hls")],
      ["data-dash", manifestMime("dash")], ["data-dash-url", manifestMime("dash")], ["data-mp4", "video/mp4"]]) {
      add(el.getAttribute(key), mime, null, null, false, null, info, player);
    }
  }

  let nodes = 0;
  const graph = new Map();
  function visit(data, depth = 0, encoding = false, inherited) {
    if (!data || typeof data !== "object" || depth > 8 || nodes++ >= 256 || hints.size >= PAGE_VIDEO_LIMIT) return;
    if (Array.isArray(data)) {
      for (const child of data.slice(0, 64)) visit(child, depth + 1, encoding, inherited);
      return;
    }
    if (data.drm || data.encrypted || data.has_drm || data.licenseUrl || data.keySystems) return;
    if (encoding && typeof data["@id"] === "string" && Object.keys(data).length === 1) {
      const linked = graph.get(data["@id"]);
      if (linked && linked !== data) visit(linked, depth + 1, true, inherited);
      return;
    }
    const types = Array.isArray(data["@type"]) ? data["@type"].slice(0, 8) : [data["@type"]];
    const video = types.some(t => typeof t === "string" && /^(?:https?:\/\/schema\.org\/|schema:)?VideoObject$/i.test(t));
    const media = encoding && (!data["@type"] || types.some(t => typeof t === "string" && /^(?:https?:\/\/schema\.org\/|schema:)?MediaObject$/i.test(t)));
    const info = video || media ? {
      title: data.name || data.headline || inherited?.title, height: data.height?.value || data.height || inherited?.height,
      poster: (Array.isArray(data.thumbnailUrl) ? data.thumbnailUrl[0] : data.thumbnailUrl) || inherited?.poster,
    } : undefined;
    if (video || media) {
      const urls = Array.isArray(data.contentUrl) ? data.contentUrl.slice(0, PAGE_VIDEO_LIMIT) : [data.contentUrl];
      for (const url of urls) {
        if (typeof url === "string") add(url, data.encodingFormat, null, null, false, null, info);
        else if (url && Object.keys(url).length === 1) add(url["@id"], data.encodingFormat, null, null, false, null, info);
      }
    }
    for (const field of ["@graph", "video", "itemListElement", "item", "mainEntity", "hasPart", "subjectOf", "encoding", "associatedMedia"]) {
      visit(data[field], depth + 1, video && (field === "encoding" || field === "associatedMedia"), info);
    }
  }
  let remaining = 512 * 1024;
  const scripts = document.querySelectorAll('script[type="application/ld+json" i]');
  for (let i = 0; i < Math.min(scripts.length, 24) && hints.size < PAGE_VIDEO_LIMIT; i++) {
    const text = scripts[i].textContent;
    if (!text || text.length > remaining) continue;
    remaining -= text.length;
    try {
      const doc = JSON.parse(text);
      graph.clear();
      const entries = Array.isArray(doc) ? doc : doc?.["@graph"];
      if (Array.isArray(entries)) for (const item of entries.slice(0, 64)) {
        const id = item?.["@id"];
        if (typeof id === "string" && id.length <= 1024) graph.set(id, graph.has(id) ? null : item);
      }
      visit(doc);
    } catch {}
  }
  // Pull a bounded list of video addresses from the page world. A forged
  // response is still just a suggestion and cannot start a network request.
  if (typeof CustomEvent === "function") {
    let received = false;
    function receive(e) {
      if (received || e.target !== window || typeof e.detail !== "string" || e.detail.length > 150000) return;
      received = true;
      try {
        const list = JSON.parse(e.detail);
        if (Array.isArray(list)) for (const item of list.slice(0, PAGE_VIDEO_LIMIT)) add(item?.url, item?.mime, item?.audio, item?.fullBytes, item?.dashFile, item?.audioChoices, item);
      } catch {}
    }
    window.addEventListener("klippo-config-list", receive, true);
    try { window.dispatchEvent(new CustomEvent("klippo-read-config")); }
    finally { window.removeEventListener("klippo-config-list", receive, true); }
  }
  // Dynamic player settings stay visible even when a long static
  // recommendation list already filled the page metadata budget.
  return [...new Set([...recent, ...hints.keys()])].map(url => hints.get(url)).filter(Boolean).slice(0, PAGE_VIDEO_LIMIT);
}

// A same-document notification is only a candidate. Check the browser's
// own resource history or let the worker require its matching frame record.
function listenForPlaylists(resources, submit) {
  let start = 0, count = 0;
  window.addEventListener("klippo-video-signature", event => {
    if (event.target !== window || typeof event.detail !== "string" || event.detail.length > 18000) return;
    if (Date.now() - start > 5000) { start = Date.now(); count = 0; }
    if (++count > 32) return;
    try {
      const { url, request, mime } = JSON.parse(event.detail);
      if (typeof url !== "string" || url !== playerAddress(url) || typeof request !== "string" ||
          request !== playerAddress(request) || !VERIFIED_VIDEO_TYPES.has(mime)) return;
      const entry = resources.latest(request);
      if (entry && (entry.responseStatus >= 300 || notMedia(mediaMime(entry.contentType)))) return;
      submit({ type: "video-signature", url, mime });
    } catch {}
  }, true);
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

// The page may identify a player but cannot supply a new downloadable URL.
// The caller only considers links already matched to this frame by Klippo.
function playerOwner(video) {
  let owner;
  if (typeof CustomEvent !== "function" || !video.dispatchEvent) return;
  function receive(e) {
    if (e.target !== video || typeof e.detail !== "string" || e.detail.length > 10000) return;
    try {
      const info = JSON.parse(e.detail);
      const url = typeof info.url === "string" && playerAddress(info.url);
      owner = { key: url ? mediaKey(url) : "", blob: info.kind === "blob", stream: info.kind === "stream", ambiguous: info.ambiguous === true };
    } catch {}
  }
  video.addEventListener("klippo-player-owner", receive, true);
  try { video.dispatchEvent(new CustomEvent("klippo-identify-player", { bubbles: true, composed: true })); }
  finally { video.removeEventListener("klippo-player-owner", receive, true); }
  return owner;
}

// Decode only the index ranges while the bar is visible. The complete
// file is turned into a Blob on click, never sent through extension messages.
function inlineVideo(url) {
  const header = /^data:(video\/(?:mp4|webm)|application\/octet-stream)(?:;codecs=[^;]{1,120})?;base64,/i.exec(url.slice(0, 200));
  if (!header || typeof atob !== "function") return;
  const start = header[0].length;
  const length = url.length - start;
  const padding = url.endsWith("==") ? 2 : url.endsWith("=") ? 1 : 0;
  if (!length || length > 4 * Math.ceil(64 * 1024 * 1024 / 3) || length % 4 === 1 ||
      padding && length % 4 || /[^a-z0-9+/]/i.test(url.slice(start, url.length - padding))) return;
  const size = Math.floor(length * 3 / 4) - padding;
  if (size < 12 || size > 64 * 1024 * 1024) return;
  function read(at, count) {
    if (at < 0 || at >= size) return;
    const first = Math.floor(at / 3);
    const end = Math.ceil(Math.min(size, at + count) / 3);
    const bytes = atob(url.slice(start + first * 4, start + end * 4));
    const out = new Uint8Array(Math.min(count, size - at));
    for (let i = 0; i < out.length; i++) out[i] = bytes.charCodeAt(i + at % 3);
    return out;
  }
  function blob(type) {
    const parts = [];
    for (let i = 0; i < size; i += 196608) parts.push(read(i, 196608));
    return new Blob(parts, { type: "video/" + type });
  }
  return { size, read, blob, mime: header[1].toLowerCase() };
}

// Only the current document's Blob registry or bounded inline video.
// MediaSource URLs, revoked Blobs and cameras have no complete file.
async function localVideo(url) {
  const info = globalThis.KlippoMediaHead;
  if (!info || !/^https?:$/.test(location.protocol)) return;
  const inline = inlineVideo(url);
  if (!inline && (!url.startsWith("blob:") || url.length > 8192 || new URL(url).origin !== location.origin)) return;
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), 4000);
  let size = inline?.size, mime;
  async function range(start) {
    if (inline) return inline.read(start, info.HEAD_BYTES);
    const response = await fetch(url, { headers: { Range: "bytes=" + start + "-" + (start + info.HEAD_BYTES - 1) },
      signal: controller.signal, redirect: "error", credentials: "omit" });
    const header = response.headers.get("content-range");
    const match = /^bytes (\d+)-\d+\/(\d+)$/i.exec(header || "");
    if (response.status === 206 && match && +match[1] === start) size = +match[2];
    else if (response.status === 200 && !start) size = Number(response.headers.get("content-length"));
    else return;
    if (!Number.isSafeInteger(size) || size <= 0 || start >= size || !response.body) return;
    const reader = response.body.getReader();
    const b = new Uint8Array(Math.min(size - start, info.HEAD_BYTES));
    let pos = 0;
    try {
      while (pos < b.length) {
        const part = await reader.read();
        if (part.done) break;
        const length = Math.min(part.value.length, b.length - pos);
        b.set(part.value.subarray(0, length), pos);
        pos += length;
      }
    } finally {
      reader.cancel().catch(() => {});
    }
    return b.subarray(0, pos);
  }
  try {
    const head = await range(0);
    if (!head || head.length < 12) return;
    if (head[0] === 0x1a && head[1] === 0x45 && head[2] === 0xdf && head[3] === 0xa3) mime = "webm";
    else if (["ftyp", "moov", "mdat", "free", "skip", "wide", "uuid"].includes(String.fromCharCode(...head.subarray(4, 8)))) mime = "mp4";
    else return;
    if (inline && inline.mime.startsWith("video/") && inline.mime !== "video/" + mime) return;
    const details = await info.mediaHeadDetails(head, range, size, true);
    if (!details?.hasVideo || details.encrypted || details.segment) return;
    return { local: true, inline: inline?.blob, url, key: inline ? "local-inline" : url, type: mime, size, kind: "file",
      text: "Save local " + mime.toUpperCase() + " · " + (size / 1048576).toFixed(2) + " MB" };
  } finally {
    clearTimeout(timer);
    controller.abort();
  }
}

// Resolve a unique group using video duration. Resolution is only a
// tiebreaker, since a player can switch quality while the menu is open.
function matchingRenditions(video, entries) {
  const group = item => item.masterUrl || item.url;
  const groups = new Map();
  for (const item of entries) {
    if (item.audioOnly || item.disabled) continue;
    const id = group(item);
    if (!groups.has(id)) groups.set(id, []);
    groups.get(id).push(item);
  }
  for (const [key, values] of groups) {
    const known = values.filter(item => item.duration > 0);
    if (!known.length) return []; // A competing player may have an unknown length.
    if (!known.some(item => Math.abs(video.duration - item.duration) <= 1)) groups.delete(key);
  }
  if (groups.size > 1 && video.videoHeight && video.videoWidth) {
    const height = Math.min(video.videoHeight, video.videoWidth);
    for (const [key, values] of groups) {
      if (values.every(item => item.height && item.height !== height)) groups.delete(key);
    }
  }
  if (groups.size !== 1) return [];
  const id = groups.keys().next().value;
  return entries.filter(item => group(item) === id);
}
