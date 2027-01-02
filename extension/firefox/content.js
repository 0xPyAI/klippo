// The video panel and stream picker. background.js supplies the available streams.
(() => {
  if (window.__klippoPanel) return;
  window.__klippoPanel = true;

  const api = globalThis.browser ?? globalThis.chrome;
  const MIN_WIDTH = 200;
  const MIN_HEIGHT = 110;
  const SHOW_MS = 5000; // after a video starts or a new stream is found
  const LINGER_MS = 1500; // after the pointer leaves the video

  let items = [];
  let receivedUpdate = false;
  let magnetCapture = false; // Klippo takes clicked magnet links
  let target = null; // the <video> the button belongs to
  let shownUntil = 0;
  let lastHover = 0;
  let pointer = null;
  let menuOpen = false;
  let statusUntil = 0;
  let frame = 0;
  let drmAssist = false; // temporary capture assist while a tab is recorded
  let drmAssistTimer = 0;
  const dismissed = new WeakMap(); // video -> playlist, which can change between lessons
  const reported = new WeakMap();
  const videos = document.getElementsByTagName("video");

  function alive() {
    try {
      return !!api.runtime.id;
    } catch (e) {
      return false;
    }
  }

  function send(message) {
    if (!alive()) return Promise.resolve(null);
    try {
      return Promise.resolve(api.runtime.sendMessage(message)).catch(() => null);
    } catch (e) {
      return Promise.resolve(null);
    }
  }

  // ---- panel (closed shadow root, built without innerHTML for Trusted Types pages) ----

  const CSS = `
    :host { all: initial; }
    .wrap {
      --bg: #fff; --fg: #19233c; --muted: #576783; --stroke: #dce4f1; --accent: #2457e7;
      --hover: #edf2ff; --ok: #007251; --err: #b32338;
      position: relative; font: 13px/1.4 "Segoe UI", system-ui, sans-serif;
      color: var(--fg); direction: ltr; text-align: left;
    }
    @media (prefers-color-scheme: dark) {
      .wrap {
        --bg: #191f2d; --fg: #edf2fc; --muted: #adbcd2; --stroke: #364056; --accent: #a1baff;
        --hover: #243352; --ok: #67e4ba; --err: #ff97aa;
      }
    }
    .bar, .menu {
      background: var(--bg); border: 1px solid var(--stroke); border-radius: 11px;
      box-shadow: 0 2px 5px #0919351c, 0 6px 24px #09193529; box-sizing: border-box;
    }
    .bar { display: flex; width: max-content; max-width: min(360px, 100vw - 12px); overflow: hidden; }
    button { all: unset; box-sizing: border-box; cursor: pointer; display: flex; align-items: center; gap: 8px; }
    button:hover { background: var(--hover); }
    button:focus-visible { outline: 2px solid var(--accent); outline-offset: -3px; border-radius: 9px; }
    .main { font-weight: 600; padding: 7px 12px 7px 9px; overflow-wrap: anywhere; min-width: 0; }
    .main svg { flex: none; }
    .close { border-left: 1px solid var(--stroke); padding: 0 10px; font-size: 18px; color: var(--muted); }
    .arrow { width: 6px; height: 6px; border: solid currentColor; border-width: 0 1.6px 1.6px 0;
             transform: rotate(45deg); margin: -3px 2px 0 3px; flex: none; }
    .main[aria-expanded=true] .arrow { transform: rotate(225deg); margin-top: 3px; }
    .ok { color: var(--ok); }
    .err { color: var(--err); }
    .mini .main { padding: 6px; gap: 4px; }
    .mini .close { display: none; }
    /* Keep the video controls compact without clipping multi-line status messages. */
    .media-bar { font-size: 12px; line-height: 1.25; border-radius: 7px;
                 box-shadow: 0 1px 3px #0919351c, 0 3px 12px #09193524; }
    .media-bar .main { min-height: 24px; padding: 3px 8px 3px 5px; gap: 5px; }
    .media-bar .main svg { width: 16px; height: 16px; }
    .media-bar .arrow { margin-left: 1px; }
    .media-bar .record { border-left: 1px solid var(--stroke); width: 26px; justify-content: center; flex: none; }
    .media-bar .record::before { content: ""; width: 9px; height: 9px; border-radius: 50%; background: #e33b53; }
    .media-bar .record:hover::before { box-shadow: 0 0 0 3px #e33b532b; }
    .wrap [hidden] { display: none !important; }
    .capture { width: min(316px, 100vw - 24px); max-height: calc(100vh - 24px); overflow: auto; padding: 14px;
               border-radius: 12px; box-sizing: border-box; background: var(--bg); border: 1px solid var(--stroke);
               box-shadow: 0 6px 30px #09193540; }
    .capture-head, .capture-actions, .capture label { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
    .capture-head { justify-content: space-between; }
    .capture[data-state="recording"] strong::before { content: ""; display: inline-block; width: 8px; height: 8px;
               background: #e33b53; border-radius: 50%; margin-right: 6px; }
    .clock { color: var(--muted); font-variant-numeric: tabular-nums; font-size: 12px; }
    .capture-info { margin-top: 6px; color: var(--muted); font-size: 12px; }
    .capture[data-state="error"] .capture-info { color: var(--err); }
    .capture-options { margin-top: 12px; display: grid; gap: 8px; }
    .capture label { cursor: pointer; }
    .capture input { accent-color: #2457e7; margin: 0; width: 15px; height: 15px; }
    .capture-actions { justify-content: flex-end; margin-top: 12px; }
    .capture-actions button { border-radius: 7px; background: var(--hover); padding: 7px 10px; font-weight: 600; }
    .capture-actions button:hover { filter: brightness(.92); }
    .capture-actions .dismiss { background: transparent; color: var(--muted); margin-right: auto; padding-inline: 4px; }
    .capture-actions .primary { background: #2457e7; color: #fff; }
    .capture[data-state="recording"] .primary, .capture[data-state="paused"] .primary { background: #b32338; }
    .media-bar .close { order: 2; flex: none; width: 25px; padding: 0; justify-content: center; font-size: 16px; line-height: 1; }
    .mini .media-bar .main { padding-inline: 4px; gap: 4px; }
    .menu {
      position: absolute; top: calc(100% + 6px); width: min(342px, 100vw - 16px); overflow: auto;
      padding: 5px; scrollbar-width: thin; overscroll-behavior: contain;
    }
    .menu.above { top: auto; bottom: calc(100% + 6px); }
    .heading { padding: 6px 10px 9px; margin-bottom: 3px; border-bottom: 1px solid var(--stroke);
               font-weight: 600; font-size: 12px; color: var(--muted); }
    .soundtrack { display: flex; align-items: center; gap: 9px; padding: 6px 10px 4px;
                  font-size: 12px; font-weight: 600; color: var(--muted); }
    .soundtrack select { font: inherit; color: var(--fg); background: var(--bg); border: 1px solid var(--stroke);
                         flex: 1; min-width: 0; border-radius: 6px; cursor: pointer; padding: 5px 6px; }
    .soundtrack select:focus-visible { outline: 2px solid var(--accent); outline-offset: 1px; }
    .row { width: 100%; text-align: left; justify-content: space-between; padding: 10px; border-radius: 7px; font-weight: 600; }
    .row span { overflow-wrap: anywhere; }
    .row svg { flex: none; color: var(--accent); }
    .row .note { display: block; color: var(--muted); font-size: 12px; font-weight: 400; margin-top: 3px; }
    .row:disabled { cursor: default; color: var(--muted); background: transparent; }
  `;

  function el(tag, cls, text) {
    const node = document.createElement(tag);
    if (cls) node.className = cls;
    if (text) node.textContent = text;
    return node;
  }

  // Klippo's logo (the K with the download arrow and the play mark) as flat
  // shapes in a box of 1000 units, the same as LOGO_SHAPES in src/gui/icons.rs.
  // It is drawn node by node, not loaded as a picture: a page's content
  // security policy can block a picture address, but not these nodes.
  const LOGO_SHAPES = [
    ["102,0 329,0 329,400 102,400", "#10c4fd"],
    ["102,400 329,400 329,770 102,770", "#2e8cfb"],
    ["8,770 423,770 215.5,1000", "#3264fd"],
    ["690,0 975,0 990,30 819,220 492,220", "#0cb4fd"],
    ["492,220 819,220 566,501 329,501 329,401", "#1c80fa"],
    ["329,601 329,501 566,501 819,782 492,782", "#3e56f9"],
    ["492,782 819,782 990,972 975,1000 690,1000", "#16a0fb"],
    ["727,338 990,501 727,664", "#1684fd"],
  ];

  function node(tag, attrs) {
    const n = document.createElementNS("http://www.w3.org/2000/svg", tag);
    for (const [k, v] of Object.entries(attrs)) n.setAttribute(k, v);
    return n;
  }

  function downloadIcon() {
    const svg = node("svg", { width: "18", height: "18", viewBox: "0 0 24 24", "aria-hidden": "true" });
    svg.append(node("path", { d: "M12 3v12m-5-5 5 5 5-5M4 15v5h16v-5", fill: "none", stroke: "currentColor",
      "stroke-width": "1.8", "stroke-linecap": "round", "stroke-linejoin": "round" }));
    return svg;
  }

  function logoIcon() {
    // The white tile (1316 units) with its thin rim; the glyph takes 76 % of it.
    const svg = node("svg", { width: "22", height: "22", viewBox: "0 0 1316 1316", "aria-hidden": "true" });
    svg.append(node("rect", { x: "30", y: "30", width: "1256", height: "1256", rx: "246", fill: "#fafbfd", stroke: "#bec2c9", "stroke-width": "60" }));
    const glyph = node("g", { transform: "translate(158 158)", "stroke-width": "14", "stroke-linejoin": "round" });
    // The thin line in each shape's own colour closes the seams between the shapes.
    for (const [points, fill] of LOGO_SHAPES) glyph.append(node("polygon", { points, fill, stroke: fill }));
    svg.append(glyph);
    return svg;
  }

  const host = document.createElement("klippo-video-panel");
  host.style.setProperty("all", "initial", "important");
  host.style.setProperty("position", "fixed", "important");
  host.style.setProperty("z-index", "2147483647", "important");
  host.style.setProperty("top", "0", "important");
  host.style.setProperty("left", "0", "important");
  host.style.setProperty("display", "none", "important");
  const root = host.attachShadow({ mode: "closed" });
  function style(shadow) {
    try {
      const sheet = new CSSStyleSheet();
      sheet.replaceSync(CSS);
      shadow.adoptedStyleSheets = [sheet];
    } catch (e) {
      shadow.append(el("style", "", CSS));
    }
  }
  style(root);
  const wrap = el("div", "wrap");
  const bar = el("div", "bar media-bar");
  const main = el("button", "main");
  const label = el("span", "", "Download this video");
  label.setAttribute("aria-live", "polite");
  const arrow = el("span", "arrow");
  main.append(logoIcon(), label, arrow);
  const close = el("button", "close", "×");
  close.title = "Hide for this video";
  close.setAttribute("aria-label", close.title);
  const record = el("button", "record");
  record.title = "Record this player";
  record.setAttribute("aria-label", record.title);
  record.hidden = true;
  bar.append(main, close, record);
  const menu = el("div", "menu");
  menu.id = "streams";
  menu.setAttribute("role", "group");
  menu.setAttribute("aria-label", "Available downloads");
  menu.hidden = true;
  wrap.append(bar, menu);
  root.append(wrap);

  // The panel stays while the pointer rests on it.
  let overPanel = false;
  host.addEventListener("pointerenter", () => (overPanel = true));
  host.addEventListener("pointerleave", () => {
    overPanel = false;
    lastHover = Date.now();
    schedule();
  });
  for (const type of ["mousedown", "mouseup", "click", "dblclick", "pointerdown", "pointerup", "keydown"]) {
    // Keep clicks on the panel away from the player (pause, fullscreen).
    host.addEventListener(type, (e) => e.stopPropagation());
  }

  function attach() {
    const fs = document.fullscreenElement;
    // Inside a fullscreen player (but never inside <video>, which shows no children).
    const parent = fs && fs.tagName !== "VIDEO" ? fs : document.documentElement;
    if (parent && host.parentNode !== parent) parent.append(host);
  }

  // ---- what to show ----

  // Web components can place the video several shadow roots deep. Discover them
  // on page restoration, a new stream or pointer entry, never in the frame loop.
  const watchedRoots = new WeakSet();
  const shadowVideos = new Set();
  const remembered = new WeakSet();
  const sources = new WeakMap();
  const encrypted = new WeakMap();
  const localFiles = new WeakMap();
  let frameId = window === window.top ? 0 : null;

  // Chromium exposes a special extension method. Firefox exposes a property.
  // Limit the extra lookup to possible component hosts. Leave native controls
  // (input, video, etc.) and Klippo's own closed panels alone.
  const rootHosts = new Set(["article", "aside", "blockquote", "body", "div", "footer", "h1", "h2", "h3",
    "h4", "h5", "h6", "header", "main", "nav", "p", "section", "span"]);
  const componentRoots = new WeakMap();
  function componentRoot(el) {
    if (!el || el === host || el === linksHost || el.localName === "klippo-player-recorder") return null;
    const visible = el.shadowRoot || componentRoots.get(el);
    if (visible) return visible;
    const name = el.localName;
    if (!name || (!name.includes("-") && !rootHosts.has(name))) return null;
    if (typeof HTMLElement !== "undefined" && !(el instanceof HTMLElement)) return null;
    try {
      const tree = el.openOrClosedShadowRoot ?? api.dom?.openOrClosedShadowRoot?.(el);
      if (tree && tree.host === el && typeof tree.querySelectorAll === "function") {
        componentRoots.set(el, tree);
        return tree;
      }
    } catch {} // Restricted frames and older browsers still get regular detection.
    return null;
  }

  function discover(scope = document) {
    const found = [];
    const roots = new Set([scope]);
    function visit(el) {
      const shadow = componentRoot(el);
      if (shadow) roots.add(shadow);
      if (!(el instanceof HTMLMediaElement)) return;
      found.push(el);
      if (el.tagName === "VIDEO" && el.getRootNode().host && !remembered.has(el)) {
        shadowVideos.add(new WeakRef(el));
        remembered.add(el);
      }
    }
    for (const tree of roots) {
      if (tree.host && componentRoot(tree.host) === tree && !watchedRoots.has(tree)) {
        watchMedia(tree);
        watchInsertions(tree);
        watchedRoots.add(tree);
      }
      visit(tree);
      for (const el of tree.querySelectorAll("*")) visit(el);
    }
    return found;
  }

  // Observe insertions only, never attributes, text or playback progress.
  // Each root owns its observer so removing the component releases it too.
  function watchInsertions(tree) {
    new MutationObserver(records => {
      const added = new Set();
      for (const record of records) {
        for (const el of record.addedNodes) {
          if (!el.isConnected || el === host || el === linksHost) continue;
          if (el instanceof HTMLMediaElement || el.childElementCount || componentRoot(el)) added.add(el);
        }
      }
      for (const el of added) {
        if (added.has(el.parentElement)) continue;
        for (const media of discover(el)) {
          if (media.readyState >= 1) onMedia({ type: "mounted", target: media });
        }
      }
    }).observe(tree, { childList: true, subtree: true });
  }

  function playerVideos() {
    if (!shadowVideos.size) return videos;
    const all = [...videos];
    for (const ref of shadowVideos) {
      const v = ref.deref();
      if (v?.isConnected && v.getRootNode().host) all.push(v);
      else {
        shadowVideos.delete(ref);
        if (v) remembered.delete(v);
      }
    }
    return all;
  }

  function pageAddress() {
    // Never send a data: document or an opaque blob: ID as the page referrer.
    return /^https?:/i.test(location.href) ? location.href :
      mediaAddress(document.referrer) || mediaAddress(location.origin);
  }

  function inFrame(item) {
    return !item.frames || (frameId !== null && item.frames.includes(frameId));
  }

  // Dedicated workers can attach a MediaSourceHandle to srcObject. Only
  // match an observed playlist for those players. WebRTC, camera streams,
  // local files and unknown object types must never inherit a tab's streams.
  function workerPlayer(video) {
    const value = video.srcObject;
    if (!value) return false;
    if (typeof MediaStream !== "undefined" && value instanceof MediaStream) return false;
    return typeof MediaSourceHandle !== "undefined" ? value instanceof MediaSourceHandle :
      Object.prototype.toString.call(value) === "[object MediaSourceHandle]";
  }

  function blocked(video) {
    return video.mediaKeys || (video.srcObject && !workerPlayer(video)) ||
      (encrypted.has(video) && encrypted.get(video) === video.currentSrc);
  }

  function protectedVideo(video) {
    return !!video && video.tagName === "VIDEO" &&
      (!!video.mediaKeys || (encrypted.has(video) && encrypted.get(video) === video.currentSrc));
  }

  // Put protected videos on the normal compositing path while a recording
  // runs. The assist affects only playback that EME already protects.
  function applyDrmAssist() {
    if (!drmAssist || !globalThis.KlippoDrmCapture) return;
    for (const video of new Set([...discover(), ...playerVideos()])) {
      if (protectedVideo(video)) globalThis.KlippoDrmCapture.attach(video);
    }
  }

  function usableEntry(entry) {
    if (!entry || !["fetch", "xmlhttprequest", "video", "audio", "link"].includes(entry.initiatorType)) return false;
    // Cross-origin entries can omit status. Reject explicit errors and login pages.
    return !(entry.responseStatus >= 300) && !notMedia(mediaMime(entry.contentType));
  }

  // Match an undeclared blob or worker only when this frame has one
  // player and a single identifiable manifest.
  function soleManifest(video) {
    if ((!/^blob:/i.test(video.currentSrc) && !workerPlayer(video)) || video.readyState < 1 || blocked(video) ||
        playerVideos().length !== 1 || items.some(inFrame)) return null;
    let found = null;
    for (const entry of resources.playlists()) {
      if (!usableEntry(entry)) continue;
      const url = playerAddress(entry.name);
      if (!url) continue;
      const kind = resourcePlaylistKind(url, mediaMime(entry.contentType));
      if (!kind) continue;
      if (found) return null;
      found = { key: mediaKey(url), mime: manifestMime(kind), observed: true };
    }
    return found;
  }

  function matchesPlayer(item, key) {
    return item.url === key || item.masterUrl === key || item.requestUrl === key;
  }

  function sourceInfo(video, value, type, native = false) {
    const url = playerAddress(value, video.baseURI);
    if (!url) return null;
    const key = mediaKey(url);
    const entry = resources.latest(url, !!manifestKind(url, mediaMime(type)));
    const mime = mediaMime(entry?.contentType);
    if (mediaPart(url, mime) || notMedia(mime)) return null;
    if (entry?.responseStatus >= 300) return null;
    const observed = usableEntry(entry) || (native && video.currentSrc === value);
    const kind = (entry && resourcePlaylistKind(url, mime)) || manifestKind(url, mediaMime(type));
    const known = items.some(i => inFrame(i) && matchesPlayer(i, key));
    // A source tag can describe an unused alternative. Only the native
    // currentSrc or evidence of actual playback can activate a fallback.
    if (!native && !known && !(observed && kind)) return null;
    if (!native && (mime === "application/xml" || mime === "text/xml") && kind !== "dash") return null;
    return { key, mime: kind ? manifestMime(kind) : mediaMime(type) || mime, observed, direct: native && !kind };
  }

  // A player may keep its playlist in data-src after assigning a temporary
  // blob to the native element. sourceInfo still requires playback evidence.
  function declaredAddress(el, current) {
    const src = el.getAttribute?.("src") || el.src;
    if (src && !(src === current && /^blob:/i.test(src))) return src;
    return el.getAttribute?.("data-src") || "";
  }

  // null means a player without a declared address (use this frame's streams).
  // An unresolved declaration must not inherit an unrelated player’s results.
  function playerSource(video, refresh = false) {
    if (!video || video.tagName === "CANVAS") return null;
    const current = video.srcObject ? "" : video.currentSrc || video.src || "";
    const cached = sources.get(video);
    if (!refresh && cached?.current === current && cached.object === video.srcObject &&
        (!cached.owner || cached.raw === declaredAddress(cached.owner, current))) {
      return cached.source;
    }
    let tags = [...video.querySelectorAll("source[src], source[data-src]")].filter(t => declaredAddress(t, current));
    let owner, raw, source;
    if (/^https?:/i.test(current)) {
      source = sourceInfo(video, current, tags.find(t => t.src === current)?.type, true);
      // Dedicated handlers such as the YouTube player supply their own list.
      if (!source && (!mediaAddress(current) || playerAddress(current))) source = { key: "" };
    } else if (current && !/^blob:/i.test(current)) {
      source = { key: "" }; // Never forward a local address to the desktop app.
      if (refresh && configReady && /^data:/i.test(current) && !blocked(video) && !siteMatches(panelCfg?.exceptions)) {
        probeLocal(video, current);
      }
    } else {
      const wrapper = video.closest?.("hls-video, dash-video, media-player, video-player, video-js") || video.getRootNode().host;
      for (let el = video; el; el = el === video ? wrapper : el.getRootNode?.().host) {
        const src = el === video && video.srcObject ? el.getAttribute("data-src") : declaredAddress(el, current);
        if (src) {
          owner = el;
          raw = src;
          break;
        }
        if (el === video) continue;
        // A wrapper can feed its own <source> children to an inner player.
        // Never scan siblings or descendants belonging to a different video.
        if (!tags.length) {
          tags = [...el.children].filter(t => t.localName === "source" && declaredAddress(t, current));
        }
        if (tags.length) break;
        if (!owner && (el.localName === "hls-video" || el.localName === "dash-video")) {
          owner = el;
          raw = src;
        }
      }
      if (raw) {
        const hint = owner.localName === "hls-video" ? manifestMime("hls") :
          owner.localName === "dash-video" ? manifestMime("dash") : owner.getAttribute("type");
        source = sourceInfo(video, raw, hint);
      }
      if (!source && tags.length) {
        const candidates = tags.map(t => sourceInfo(video, declaredAddress(t, current), t.type)).filter(Boolean);
        const played = candidates.filter(c => c.observed);
        if (played.length === 1) source = played[0];
        else if (candidates.length === 1) source = candidates[0];
      }
      if (!source && (owner || tags.length)) source = { key: "" };
      if (!source && refresh) source = soleManifest(video);
    }
    if (refresh && configReady && current.startsWith("blob:") && !blocked(video) && !siteMatches(panelCfg?.exceptions)) {
      const identity = playerOwner(video);
      if (identity?.key && items.some(i => inFrame(i) && matchesPlayer(i, identity.key))) {
        source = { key: identity.key, observed: true };
      } else if (identity?.ambiguous && !source?.key) {
        source = { ambiguous: true };
      }
      if (!identity?.stream && (identity?.blob || !source && !items.some(inFrame))) {
        probeLocal(video, current);
      }
    }
    sources.set(video, { current, object: video.srcObject, source, owner, raw });
    return source;
  }

  function playerKey(video) {
    return playerSource(video)?.key || video?.srcObject || video?.currentSrc || "";
  }

  function bigEnough(rect) {
    return rect.width >= MIN_WIDTH && rect.height >= MIN_HEIGHT && rect.bottom > 0 && rect.top < innerHeight && rect.right > 0 && rect.left < innerWidth;
  }

  function videoAt(x, y) {
    let best = null;
    let bestArea = 0;
    for (const v of playerVideos()) {
      const r = v.getBoundingClientRect();
      if (!bigEnough(r) || x < r.left || x > r.right || y < r.top || y > r.bottom) continue;
      if (r.width * r.height > bestArea) {
        best = v;
        bestArea = r.width * r.height;
      }
    }
    return best;
  }

  /** The largest video on the screen that passes `test`. */
  function largestVideo(test) {
    let best = null;
    let bestArea = 0;
    for (const v of playerVideos()) {
      if (!test(v)) continue;
      const r = v.getBoundingClientRect();
      if (bigEnough(r) && r.width * r.height > bestArea) {
        best = v;
        bestArea = r.width * r.height;
      }
    }
    return best;
  }

  const playingVideo = () => largestVideo((v) => !v.paused);
  // A video that has loaded but waits for a click (the page blocks autoplay).
  const readyVideo = () => largestVideo((v) => v.readyState >= 1);

  /** Long ids in the video's poster address (X: amplify_video_thumb/<id>/img/...). */
  function posterIds(video) {
    const poster = video && video.getAttribute && video.getAttribute("poster");
    if (!poster) return [];
    try {
      return new URL(poster, location.href).pathname
        .split("/")
        .map((s) => s.replace(/\.\w+$/, ""))
        .filter((s) => s.length >= 10 && /\d/.test(s));
    } catch (e) {
      return [];
    }
  }

  // ---- Options > General > "Customize download panels in browsers" ----

  let panelCfg = null;
  let configReady = false;

  function loadPanelConfig() {
    send({ type: "get-panel-config" }).then((resp) => {
      const first = !configReady;
      configReady = true;
      magnetCapture = !!(resp && resp.magnet);
      if (resp && resp.panel) {
        panelCfg = resp.panel;
        wrap.classList.toggle("mini", !!panelCfg.mini);
        linksWrap.classList.toggle("mini", !!panelCfg.links_mini);
      }
      if (first && !siteMatches(panelCfg?.exceptions)) {
        for (const video of playerVideos()) {
          if (video.readyState >= 1 && /^(?:blob|data):/i.test(video.currentSrc)) playerSource(video, true);
        }
      }
      if (first || resp?.panel) {
        render();
        schedule();
      }
    });
  }

  /** Site names: separated by spaces, * is a wildcard; "site.com" also covers its subdomains. */
  function siteMatches(patterns) {
    if (!patterns?.length) return false;
    const address = pageAddress().toLowerCase();
    const host = address ? new URL(address).hostname : "";
    return (patterns || []).some((p) => {
      p = String(p).trim().toLowerCase();
      if (!p) return false;
      if (!p.includes("*")) return host === p || host.endsWith("." + p) || address.startsWith(p);
      const re = new RegExp("^" + p.split("*").map((s) => s.replace(/[.+?^${}()|[\]\\/]/g, "\\$&")).join(".*") + "$");
      return re.test(host) || re.test(address);
    });
  }

  /** The checked file types, the minimum size and protected content. */
  function allowed(item) {
    const cfg = panelCfg;
    if (!cfg) return true;
    if (item.disabled && !item.unsupported && !cfg.protected) return false;
    if (item.type && Array.isArray(cfg.types) && !cfg.types.includes(item.type)) return false;
    if (item.size && cfg.min_size && item.size < cfg.min_size) return false;
    return true;
  }

  function probeLocal(video, url) {
    if (typeof fetch !== "function" && !/^data:/i.test(url) || video.readyState < 1 || localFiles.get(video)?.url === url) return;
    const record = { url };
    localFiles.set(video, record);
    localVideo(url).then(file => {
      if (!file || !alive() || localFiles.get(video) !== record || !video.isConnected ||
          video.currentSrc !== url || blocked(video) || !allowed(file) || siteMatches(panelCfg?.exceptions)) return;
      record.file = file;
      if (!target || target === video) {
        target = video;
        shownUntil = Date.now() + SHOW_MS;
        render();
        schedule();
      }
    }).catch(() => {}); // The browser may have released a MediaSource URL.
  }

  function saveLocal(video, file) {
    if (blocked(video) || file.url !== video.currentSrc || (!file.inline && !file.url.startsWith("blob:")) ||
        localFiles.get(video)?.file !== file || siteMatches(panelCfg?.exceptions)) return;
    const link = document.createElement("a");
    const temporary = file.inline && URL.createObjectURL(file.inline(file.type));
    if (temporary) setTimeout(() => URL.revokeObjectURL(temporary), 30000);
    link.href = temporary || file.url;
    const name = (document.title || "Video").replace(/[\x00-\x1f\\/:*?"<>|]/g, "_").trim().slice(0, 120);
    link.download = (name || "Video") + "." + file.type;
    link.hidden = true;
    // Keep the Blob in its owning frame. The browser saves it using its
    // own download manager and the existing file import flow.
    root.append(link);
    try { link.click(); }
    finally { link.remove(); }
    showStatus("Saving in browser…", "ok", 2500);
  }

  function choices() {
    if (!target || target.tagName === "CANVAS" || (target.srcObject && !workerPlayer(target))) return [];
    const local = items.filter(i => inFrame(i) && (!target.srcObject || i.kind === "hls" || i.kind === "dash"));
    const found = local.filter(i => allowed(i) && (!blocked(target) || i.disabled));
    const source = playerSource(target);
    const file = localFiles.get(target)?.file;
    if (file && file.url === target.currentSrc && !blocked(target) && allowed(file)) return [file];
    if (source?.ambiguous) {
      return found.map(i => ({ ...i, confirm: true, note: i.note || "Shared video segment. Check the stream or play a little longer." }));
    }
    if (source) {
      if (!source.key) return [];
      const matches = i => matchesPlayer(i, source.key);
      if (local.some(matches)) return found.filter(matches);
      if (!source.direct || blocked(target)) return [];
      const own = { key: source.key, url: source.key, text: "This video", fromElement: true,
        type: extOf(source.key), mime: source.mime };
      return allowed(own) ? [own] : [];
    }
    // Blob players in a feed can still provide a matching poster ID.
    const ids = posterIds(target);
    const mine = ids.length ? found.filter(i => ids.some(id => (i.url || "").includes(id))) : [];
    if (mine.length) return mine;
    if (found.length > 1 && Number.isFinite(target.duration) && target.duration > 0) {
      const group = matchingRenditions(target, found);
      if (group.length) return group;
    }
    if (found.length === 1 && playerVideos().length > 1 && !found[0].disabled) {
      // A lone stream in a feed can belong to a different video.
      return [{ ...found[0], confirm: true, note: found[0].note || "Several players share this frame. Check this stream before downloading." }];
    }
    if (found.length > 1 && playerVideos().length > 1) {
      return found.map(i => ({ ...i, confirm: true, note: i.note || "Several players share this frame. Check the stream before downloading." }));
    }
    return found;
  }

  let canvasUntil = 0;

  function canvasAllowed() {
    // EME-protected video cannot be drawn to a canvas, so protected playback
    // does not block a canvas on the same page. Device and call streams stay excluded.
    return configReady && alive() && allowed({ type: "webm" }) && !siteMatches(panelCfg?.exceptions) &&
      !Array.from(playerVideos()).some(v => v.srcObject && !workerPlayer(v) &&
        !(typeof MediaSource !== "undefined" && v.srcObject instanceof MediaSource));
  }

  const playerRecorder = createPlayerRecorder({
    el, style, workerPlayer,
    isProtected: protectedVideo,
    assist: {
      start(video) { globalThis.KlippoDrmCapture?.attach(video); },
      stop(video) { globalThis.KlippoDrmCapture?.detach(video); },
      refresh(video) { globalThis.KlippoDrmCapture?.refresh(video); },
    },
    permitted(video) {
      if (video.tagName === "CANVAS") return canvasAllowed();
      if (!configReady || !alive() || siteMatches(panelCfg?.exceptions)) return false;
      // Device and call streams cannot be recorded. Protected playback is
      // recorded from the tab with the DRM capture assist. A MediaSource in
      // srcObject is a player source, not a camera or a call.
      if (!video.srcObject || workerPlayer(video)) return true;
      return typeof MediaSource !== "undefined" && video.srcObject instanceof MediaSource;
    },
    onChange() { closeMenu(); render(); schedule(); },
  });

  function recordable(list) {
    // Do not unhide a player explicitly filtered by the user's settings.
    const isolated = target && (target.tagName === "CANVAS" || workerPlayer(target));
    const independent = isolated || (target?.tagName === "VIDEO" && protectedVideo(target)) || !items.some(inFrame);
    return (list.length || (independent && allowed({ type: "webm" }))) && playerRecorder.available(target);
  }

  function wanted(now) {
    if (panelCfg && siteMatches(panelCfg.exceptions)) return false;
    if (!target || !target.isConnected) return false;
    const list = choices();
    if (!list.length && !recordable(list)) return false;
    if (dismissed.has(target) && dismissed.get(target) === playerKey(target)) return false;
    if (!bigEnough(target.getBoundingClientRect())) return false;
    const usingKeyboard = root.activeElement?.matches(":focus-visible");
    return overPanel || menuOpen || usingKeyboard || now < shownUntil || now < statusUntil || now - lastHover < LINGER_MS;
  }

  function place() {
    const r = target.getBoundingClientRect();
    const w = bar.offsetWidth;
    const h = bar.offsetHeight;
    // Keep both the button and the stream list reachable near viewport edges.
    const top = Math.max(6, Math.min(r.top >= h + 12 ? r.top - h - 6 : r.top + 6, innerHeight - h - 6));
    const left = Math.max(6, Math.min(r.right - w - 6, innerWidth - w - 6));
    host.style.setProperty("transform", `translate(${Math.round(left)}px, ${Math.round(top)}px)`, "important");
    if (menuOpen) {
      const below = innerHeight - top - h;
      const above = below < 374 && top > below;
      menu.classList.toggle("above", above);
      menu.style.maxHeight = Math.max(44, Math.min(360, (above ? top : below) - 14)) + "px";
      menu.style.right = Math.min(0, left + w - menu.offsetWidth - 8) + "px";
    }
  }

  function tick() {
    frame = 0;
    const now = Date.now();
    if (pointer) {
      const canvas = pointer.canvas?.deref();
      const v = canvas?.isConnected ? canvas : videoAt(pointer.x, pointer.y);
      if (v) {
        if (v !== target && !menuOpen) setTarget(v);
        if (v === target) lastHover = now;
      }
    }
    if (!wanted(now)) {
      hide();
      return;
    }
    attach();
    if (host.style.getPropertyValue("display") === "none") {
      host.style.setProperty("display", "block", "important");
      render();
    }
    place();
    frame = requestAnimationFrame(tick);
  }

  function schedule() {
    if (!frame) frame = requestAnimationFrame(tick);
  }

  function hide() {
    host.style.setProperty("display", "none", "important");
    closeMenu();
    if (target && (!target.isConnected || target.tagName === "CANVAS")) {
      if (pointer?.canvas) pointer = null;
      target = null;
    }
  }

  function setTarget(video) {
    target = video;
    report(video, true);
    render();
  }

  function render() {
    const list = choices();
    const hasMenu = list.length > 0 && !singleDownload(list);
    const canRecord = recordable(list);
    record.title = target?.tagName === "CANVAS" ? "Record this canvas" : "Record this player";
    record.setAttribute("aria-label", record.title);
    record.hidden = !list.length || !canRecord;
    arrow.style.display = hasMenu ? "" : "none";
    if (hasMenu) {
      main.setAttribute("aria-controls", menu.id);
      main.setAttribute("aria-expanded", String(menuOpen));
    } else {
      closeMenu();
      main.removeAttribute("aria-controls");
      main.removeAttribute("aria-expanded");
    }
    if (Date.now() >= statusUntil) {
      label.className = "";
      label.textContent = !list.length && canRecord ? record.title : target?.tagName === "AUDIO" ? "Download this audio" :
        list[0]?.local ? "Save local video" : "Download this video";
      main.title = !list.length && canRecord ? record.title : list.length === 1 ? list[0].text : `${list.length} streams found`;
      main.setAttribute("aria-label", hasMenu ? "Choose a download with Klippo" : label.textContent);
    }
    // Mini mode shows the text only for a status ("Sent to Klippo").
    label.style.display = panelCfg && panelCfg.mini && Date.now() >= statusUntil ? "none" : "";
    if (menuOpen) fillMenu();
  }

  // Qualities in one group share a selector. A different manifest
  // receives different IDs, so a selection cannot drift to another clip.
  const chosenAudio = new Map();
  function withTrack(item) {
    const id = chosenAudio.get(item.tracks?.[0]?.id);
    const track = id && item.tracks?.find(t => t.id === id);
    if (!track) return item;
    return { ...item, audioId: id, text: track.text, size: track.size, disabled: track.disabled,
      note: track.note || (item.confirm ? item.note : "") };
  }

  function fillMenu(force = false) {
    const focused = root.activeElement;
    // Let a native dropdown finish opening. Revalidate on change and send.
    if (!force && focused?.localName === "select") return;
    const focusedKey = focused?.streamKey;
    const groups = new Set();
    menu.replaceChildren(el("div", "heading", "Choose a download"));
    for (const original of choices()) {
      const item = withTrack(original);
      const first = item.tracks?.[0]?.id;
      if (first && !groups.has(first)) {
        groups.add(first);
        const label = el("label", "soundtrack", "Audio track");
        const select = el("select");
        select.streamKey = "audio:" + first;
        select.setAttribute("aria-label", "Audio track for " + (item.title || item.text));
        for (const t of item.tracks) {
          const option = el("option", "", t.label);
          option.value = t.id;
          option.disabled = !!t.disabled;
          select.append(option);
        }
        select.value = item.audioId || item.tracks.find(t => t.selected)?.id || first;
        select.addEventListener("change", () => {
          if (item.tracks.some(t => t.id === select.value && !t.disabled)) chosenAudio.set(first, select.value);
          fillMenu(true);
          place();
        });
        select.addEventListener("blur", () => {
          if (menuOpen && !items.some(i => i.tracks?.[0]?.id === first)) render();
        });
        label.append(select);
        menu.append(label);
        if (focusedKey === select.streamKey) select.focus({ preventScroll: true });
      }
      const row = el("button", "row");
      row.streamKey = item.key;
      const description = el("span", "", item.text);
      row.append(description);
      row.title = item.title || item.text;
      if (item.note) description.append(el("span", "note", item.note));
      if (item.disabled) {
        row.disabled = true;
      } else {
        row.append(downloadIcon());
        row.addEventListener("click", () => {
          closeMenu();
          main.focus({ preventScroll: true });
          download(item);
        });
      }
      menu.append(row);
      if (focusedKey === item.key && !row.disabled) row.focus({ preventScroll: true });
    }
  }

  function openMenu() {
    menuOpen = true;
    main.setAttribute("aria-expanded", "true");
    fillMenu();
    menu.hidden = false;
    place();
  }

  function closeMenu() {
    if (!menuOpen) return;
    menuOpen = false;
    main.setAttribute("aria-expanded", "false");
    menu.hidden = true;
  }

  function showStatus(text, cls, ms) {
    label.style.display = "";
    label.textContent = text;
    main.title = text;
    label.className = cls;
    statusUntil = Date.now() + ms;
    setTimeout(() => {
      render();
      schedule();
    }, ms + 50);
    schedule();
  }

  let lastSend = { key: "", time: 0 };

  async function download(item) {
    // The player can switch lessons between opening the menu and clicking a row.
    if (target) playerSource(target, true);
    if (!target?.isConnected || !choices().map(withTrack).some(i => i.key === item.key && i.audioId === item.audioId && !i.disabled)) {
      render();
      schedule();
      return;
    }
    if (item.local) {
      try { saveLocal(target, item); }
      catch { showStatus("Could not save. Play this video again.", "err", 4000); }
      return;
    }
    const selection = JSON.stringify([item.key, item.audioId]);
    if (lastSend.key === selection && Date.now() - lastSend.time < 4000) return;
    lastSend = { key: selection, time: Date.now() };
    showStatus("Sending to Klippo…", "", 15000);
    const resp = await send({
      type: "download-media",
      key: item.key,
      audioId: item.audioId,
      videoOnly: item.videoOnly,
      url: item.fromElement ? item.url : undefined,
      mime: item.fromElement ? item.mime : undefined,
      poster: target?.poster || "",
      frameUrl: pageAddress(),
    });
    if (resp && resp.ok) showStatus("Sent to Klippo", "ok", 2500);
    else {
      if (lastSend.key === selection) lastSend.time = 0;
      showStatus((resp && resp.error) || "Klippo is not reachable", "err", 5000);
    }
  }

  function singleDownload(list) {
    return list.length === 1 && !list[0].tracks?.length && !list[0].disabled && !list[0].videoOnly && !list[0].confirm;
  }

  record.addEventListener("click", e => {
    if (recordable(choices())) playerRecorder.open(target, e);
  });
  main.addEventListener("click", e => {
    // A new segment can distinguish the player since the bar appeared.
    if (target) playerSource(target, true);
    const list = choices();
    if (!list.length && recordable(list)) {
      if (e.isTrusted) canvasUntil = 0;
      playerRecorder.open(target, e);
    }
    else if (singleDownload(list)) download(list[0]);
    else if (menuOpen) closeMenu();
    else if (list.length) openMenu();
  });
  close.addEventListener("click", () => {
    if (target) dismissed.set(target, playerKey(target));
    hide();
  });

  // ---- page events ----

  function report(video, refresh = false) {
    if (video.tagName === "CANVAS" || blocked(video)) return;
    const source = playerSource(video, refresh);
    if (!source?.key || reported.get(video) === source.key) return;
    const alreadyListed = items.some(i => inFrame(i) && matchesPlayer(i, source.key));
    if (!source.direct && !source.observed && !alreadyListed) return;
    reported.set(video, source.key);
    if (!source.direct && alreadyListed) return;
    send({
      type: "element-media",
      url: source.key,
      mime: source.mime,
      width: video.videoWidth || 0,
      height: video.videoHeight || 0,
      audio: video.tagName === "AUDIO",
      pageUrl: pageAddress(),
    });
  }

  // A preload or a late fetch can complete after the last play event. A
  // single animation frame coalesces a batch of network notifications.
  const resources = observePlayerResources(() => {
    if (!alive()) return;
    for (const video of playerVideos()) {
      if (video.readyState >= 1 && (video.srcObject || /^blob:/i.test(video.currentSrc))) report(video, true);
    }
    if (target) {
      render();
      schedule();
    }
  });

  listenForPlaylists(resources, send);

  // DRM hints from the page: EME key system/PSSH and license request addresses.
  window.addEventListener("klippo-drm-eme", event => {
    if (event.target !== window || typeof event.detail !== "string" || event.detail.length > 200000) return;
    try {
      const data = JSON.parse(event.detail);
      if (!data || typeof data !== "object") return;
      send({
        type: "drm-info",
        keySystem: typeof data.keySystem === "string" ? data.keySystem.slice(0, 128) : "",
        ...(typeof data.pssh === "string" && data.pssh.length <= 180000 ? { pssh: data.pssh } : {}),
      });
    } catch {}
  }, true);
  window.addEventListener("klippo-drm-license", event => {
    if (event.target !== window || typeof event.detail !== "string" || event.detail.length > 200000) return;
    try {
      const data = JSON.parse(event.detail);
      if (!data || typeof data.url !== "string") return;
      const url = playerAddress(data.url);
      if (!url) return;
      send({ type: "drm-info", licenseUrl: url, headers: data.headers && typeof data.headers === "object" ? data.headers : {} });
    } catch {}
  }, true);

  // A player can be mounted after the stream list arrived. A control or
  // overlay can receive the pointer instead of the player underneath.
  document.addEventListener("pointerover", e => {
    const path = e.composedPath();
    if (path.includes(host) || path.includes(linksHost)) return;
    const elements = new Set(path);
    if (items.length) {
      for (const el of document.elementsFromPoint?.(e.clientX, e.clientY) || []) elements.add(el);
    }
    for (const el of elements) {
      const tree = componentRoot(el);
      if (tree && !watchedRoots.has(tree)) discover(tree);
    }
  }, { capture: true, passive: true });

  document.addEventListener(
    "pointermove",
    (e) => {
      // Only a user-selected canvas can show the recording bar. Never
      // scan, inspect pixels or attach capture streams to decorative canvases.
      let canvas;
      if (e.isTrusted && !menuOpen && (e.shiftKey || canvasUntil > Date.now() || target?.tagName === "CANVAS")) {
        const path = e.composedPath();
        if (path.includes(host)) {
          pointer = null;
          return;
        }
        const candidate = path.find(el => el.tagName === "CANVAS") ||
          document.elementsFromPoint?.(e.clientX, e.clientY)?.find(el => el.tagName === "CANVAS");
        if (candidate && (e.shiftKey || canvasUntil > Date.now() || candidate === target) &&
            bigEnough(candidate.getBoundingClientRect()) && playerRecorder.available(candidate)) {
          canvas = new WeakRef(candidate);
          if (candidate !== target) {
            dismissed.delete(candidate);
            shownUntil = Date.now() + SHOW_MS;
          }
        }
      }
      if (!canvas && !videos.length && !shadowVideos.size && !target) return;
      pointer = { x: e.clientX, y: e.clientY, canvas };
      schedule();
    },
    { capture: true, passive: true }
  );
  // The script starts at document_start: <html> is there, the body is not.
  if (document.documentElement) document.documentElement.addEventListener("mouseleave", () => (pointer = null));

  function onMedia(e) {
    const tree = componentRoot(e.target);
    const media = e.target instanceof HTMLMediaElement ? e.target :
      tree && discover(tree).find(m => m.tagName === "VIDEO");
    if (!media) return;
    if (e.type === "encrypted") {
      localFiles.delete(media);
      encrypted.set(media, media.currentSrc);
      if (drmAssist) globalThis.KlippoDrmCapture?.attach(media);
      render();
      schedule();
      return;
    }
    if (e.type === "emptied") {
      localFiles.delete(media);
      sources.delete(media);
      reported.delete(media);
      encrypted.delete(media);
      if (target === media) hide();
      return;
    }
    if (e.type === "loadedmetadata" && sources.get(media)?.source?.direct) reported.delete(media);
    report(media, true);
    if (media.tagName === "AUDIO") return;
    if (e.type !== "play" && (!items.length || (target?.isConnected && target !== media))) return;
    if (!bigEnough(media.getBoundingClientRect())) return;
    if (!menuOpen) setTarget(media);
    shownUntil = Date.now() + SHOW_MS;
    schedule();
  }

  let clickedVideo;
  function rememberClick(e) {
    const video = e.composedPath().find(el => el instanceof HTMLMediaElement && el.tagName === "VIDEO");
    clickedVideo = video && { ref: new WeakRef(video), key: playerKey(video), time: Date.now() };
  }

  function watchMedia(root) {
    for (const type of ["play", "loadedmetadata", "encrypted", "emptied"]) root.addEventListener(type, onMedia, true);
    root.addEventListener("contextmenu", rememberClick, true);
  }
  watchMedia(document);

  function downloadClickedVideo() {
    const video = clickedVideo?.ref.deref();
    if (video?.isConnected) playerSource(video, true);
    if (!video?.isConnected || Date.now() - clickedVideo.time > 60000 || blocked(video) ||
        clickedVideo.key !== playerKey(video) || (panelCfg && siteMatches(panelCfg.exceptions))) return;
    clickedVideo = null;
    closeMenu();
    setTarget(video);
    shownUntil = Date.now() + SHOW_MS;
    schedule();
    const list = choices();
    if (singleDownload(list)) download(list[0]);
    else if (list.length) openMenu();
  }

  document.addEventListener("fullscreenchange", schedule);
  document.addEventListener(
    "keydown",
    (e) => {
      if (e.key === "Escape") {
        canvasUntil = 0;
        if (target?.tagName === "CANVAS") hide();
      }
      if (e.key === "Escape" && menuOpen) {
        closeMenu();
        if (e.composedPath().includes(host)) main.focus({ preventScroll: true });
      }
    },
    true
  );
  document.addEventListener("mousedown", (e) => {
    if (menuOpen && !e.composedPath().includes(host)) closeMenu();
  }, true);
  document.addEventListener("focusin", (e) => {
    if (menuOpen && !e.composedPath().includes(host)) closeMenu();
  }, true);

  function setItems(next) {
    const fresh = next.some(i => inFrame(i) && !items.some(prev => prev.key === i.key && inFrame(prev)));
    items = next;
    for (const group of chosenAudio.keys()) {
      if (!items.some(i => i.tracks?.[0]?.id === group)) chosenAudio.delete(group);
    }
    if (fresh) {
      if (!playerVideos().length) discover();
      // A new stream was found: show the button on the playing video for a
      // moment, or on a video that waits for a click on play.
      const v = (target && !target.paused && target.isConnected && target) || playingVideo() || readyVideo();
      if (v) {
        if (!menuOpen) setTarget(v);
        shownUntil = Date.now() + SHOW_MS;
      }
    }
    render();
    schedule();
  }

  // ---- Panel for selected links ----

  const linksHost = document.createElement("klippo-links-panel");
  for (const [k, v] of [["all", "initial"], ["position", "fixed"], ["z-index", "2147483647"], ["top", "0"], ["left", "0"], ["display", "none"]]) {
    linksHost.style.setProperty(k, v, "important");
  }
  const linksRoot = linksHost.attachShadow({ mode: "closed" });
  style(linksRoot);
  const linksWrap = el("div", "wrap");
  const linksBar = el("div", "bar");
  const linksMain = el("button", "main");
  const linksLabel = el("span", "", "Download with Klippo");
  linksMain.append(logoIcon(), linksLabel);
  const linksClose = el("button", "close", "×");
  linksClose.title = "Hide";
  linksClose.setAttribute("aria-label", "Hide selected links");
  linksLabel.setAttribute("aria-live", "polite");
  linksBar.append(linksMain, linksClose);
  linksWrap.append(linksBar);
  linksRoot.append(linksWrap);
  for (const type of ["mousedown", "mouseup", "click", "pointerdown", "pointerup"]) {
    linksHost.addEventListener(type, (e) => e.stopPropagation());
  }
  let selectedLinks = [];
  let linksTimer = 0;
  let linksStatusUntil = 0;

  function linksWanted() {
    const cfg = panelCfg;
    if (!cfg) return true; // Default: any selected links
    if (cfg.links === "never") return false;
    if (cfg.links === "sites") return siteMatches(cfg.links_sites);
    return true;
  }

  /** Links in the selection: <a> elements and addresses written in the text. */
  function linksInSelection() {
    const sel = window.getSelection && window.getSelection();
    if (!sel || sel.isCollapsed || !sel.rangeCount) return [];
    const range = sel.getRangeAt(0);
    let top = range.commonAncestorContainer;
    if (top.nodeType !== 1) top = top.parentElement;
    if (!top) return [];
    const seen = new Set();
    const add = (href) => {
      if (/^(https?|ftp):/i.test(href)) seen.add(href.split("#")[0]);
    };
    const outer = top.closest && top.closest("a[href]");
    if (outer) add(outer.href);
    for (const a of top.querySelectorAll("a[href]")) {
      if (sel.containsNode(a, true)) add(a.href);
    }
    for (const m of sel.toString().matchAll(/\b(?:https?|ftp):\/\/[^\s<>"']+/gi)) add(m[0].replace(/[).,;:!?]+$/, ""));
    return [...seen];
  }

  function hideLinks() {
    linksHost.style.setProperty("display", "none", "important");
  }

  function showLinks() {
    const sel = window.getSelection();
    if (!sel || !sel.rangeCount) return hideLinks();
    const r = sel.getRangeAt(0).getBoundingClientRect();
    if (!r.width && !r.height) return hideLinks();
    const n = selectedLinks.length;
    if (Date.now() >= linksStatusUntil) {
      linksLabel.className = "";
      linksLabel.textContent = n === 1 ? "Download link with Klippo" : `Download ${n} links with Klippo`;
    }
    linksMain.title = selectedLinks.slice(0, 10).join("\n") + (n > 10 ? `\n… ${n - 10} more` : "");
    linksMain.setAttribute("aria-label", linksLabel.textContent);
    linksLabel.style.display = panelCfg && panelCfg.links_mini && Date.now() >= linksStatusUntil ? "none" : "";
    const fs = document.fullscreenElement;
    const parent = fs && fs.tagName !== "VIDEO" ? fs : document.documentElement;
    if (linksHost.parentNode !== parent) parent.append(linksHost);
    linksHost.style.setProperty("display", "block", "important");
    const w = linksBar.offsetWidth;
    const h = linksBar.offsetHeight;
    let top = r.bottom + 6;
    if (top + h > innerHeight - 2) top = r.top - h - 6;
    const left = Math.max(2, Math.min(r.right - w, innerWidth - w - 2));
    linksHost.style.setProperty("transform", `translate(${Math.round(left)}px, ${Math.round(Math.max(2, top))}px)`, "important");
  }

  function checkSelection() {
    clearTimeout(linksTimer);
    linksTimer = setTimeout(() => {
      const active = document.activeElement;
      if (active && (active.tagName === "INPUT" || active.tagName === "TEXTAREA" || active.isContentEditable)) return hideLinks();
      selectedLinks = linksWanted() ? linksInSelection() : [];
      if (selectedLinks.length) showLinks();
      else if (Date.now() >= linksStatusUntil) hideLinks();
    }, 250);
  }

  linksMain.addEventListener("click", async () => {
    if (!selectedLinks.length) return;
    linksStatusUntil = Date.now() + 15000;
    linksLabel.style.display = "";
    linksLabel.textContent = "Sending to Klippo…";
    const resp = await send({ type: "download-links", urls: selectedLinks });
    linksLabel.className = resp && resp.ok ? "ok" : "err";
    linksLabel.textContent = resp && resp.ok ? "Sent to Klippo" : (resp && resp.error) || "Klippo is not reachable";
    linksStatusUntil = Date.now() + 2500;
    setTimeout(() => {
      linksStatusUntil = 0;
      hideLinks();
    }, 2500);
  });
  linksClose.addEventListener("click", hideLinks);
  document.addEventListener("mouseup", (e) => {
    if (!e.composedPath().includes(linksHost)) checkSelection();
  }, true);
  document.addEventListener("keyup", (e) => {
    if (e.key === "Escape") hideLinks();
    else if (e.shiftKey || e.key === "Shift" || ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "a")) checkSelection();
  }, true);
  document.addEventListener("mousedown", (e) => {
    if (!e.composedPath().includes(linksHost) && Date.now() >= linksStatusUntil) hideLinks();
  }, true);
  window.addEventListener("scroll", () => {
    if (linksHost.style.getPropertyValue("display") !== "none" && selectedLinks.length) showLinks();
  }, { passive: true, capture: true });

  loadPanelConfig();
  document.addEventListener("visibilitychange", () => {
    if (document.visibilityState === "visible") loadPanelConfig();
  });

  api.runtime.onMessage.addListener((msg, _sender, sendResponse) => {
    if (msg && msg.type === "klippo-media" && Array.isArray(msg.items)) {
      receivedUpdate = true;
      setItems(msg.items);
    }
    if ((msg?.type === "klippo-page-videos" && window === window.top) ||
        (msg?.type === "klippo-frame-scan" && window !== window.top)) {
      const videos = [...playerVideos()];
      const excluded = siteMatches(panelCfg?.exceptions);
      const dedicated = /(^|\.)youtube(-nocookie)?\.com$/i.test(location.hostname);
      const skip = !/^https?:/i.test(location.href) || videos.some(blocked) || excluded || dedicated;
      const diagnostics = { players: videos.length, excluded, dedicated,
        protected: videos.filter(v => blocked(v) && (!v.srcObject || v.mediaKeys)).length,
        live: videos.filter(v => v.srcObject && !workerPlayer(v) && !v.mediaKeys).length,
        blob: videos.filter(v => v.currentSrc?.startsWith("blob:")).length,
        waiting: videos.filter(v => !v.currentSrc && !v.srcObject || v.readyState === 0).length };
      const response = { page: mediaAddress(location.href), hints: skip ? [] : pageVideoHints(msg.previews === true), diagnostics };
      if (window === window.top) sendResponse(response);
      else if (response.hints.length || videos.length) send({ type: "frame-video-hints", id: msg.id, ...response });
    }
    if (msg?.type === "klippo-select-canvas") {
      const ok = canvasAllowed();
      canvasUntil = ok ? Date.now() + 30000 : 0;
      if (window === window.top) sendResponse({ ok });
    }
    if (msg?.type === "klippo-player-download") {
      downloadClickedVideo();
      sendResponse({ ok: true });
    }
    if (msg?.type === "klippo-drm-assist") {
      drmAssist = msg.on === true && alive();
      if (drmAssistTimer) {
        clearInterval(drmAssistTimer);
        drmAssistTimer = 0;
      }
      if (drmAssist) {
        applyDrmAssist();
        // Players sometimes replace the video's style while playback continues.
        drmAssistTimer = setInterval(() => {
          if (!drmAssist || !alive()) return;
          globalThis.KlippoDrmCapture?.refresh();
        }, 1000);
      } else {
        globalThis.KlippoDrmCapture?.release();
      }
      sendResponse({ ok: true, applied: globalThis.KlippoDrmCapture?.count?.() || 0 });
    }
    if (msg && msg.type === "klippo-collect-links" && window === window.top) {
      // "Download all links": the selected links, or every link of the page.
      const sel = window.getSelection && window.getSelection();
      let anchors = [...document.querySelectorAll("a[href]")];
      if (sel && !sel.isCollapsed) anchors = anchors.filter((a) => sel.containsNode(a, true));
      const seen = new Set();
      for (const a of anchors) {
        if (/^(https?|ftp):/i.test(a.href)) seen.add(a.href.split("#")[0]);
      }
      sendResponse([...seen]);
    }
  });

  // "Using special keys": report the keys held when a link is clicked,
  // and the keys held now (for pages that start the download later).
  let insDown = false;
  const keyState = (e) => ({ alt: e.altKey, shift: e.shiftKey, ctrl: e.ctrlKey, ins: insDown });
  document.addEventListener(
    "mousedown",
    (e) => {
      if (e.button !== 0) return;
      const a = e.target && e.target.closest && e.target.closest("a[href]");
      if (a && /^(https?|ftp):/i.test(a.href)) send({ type: "link-click", url: a.href, ...keyState(e) });
    },
    true
  );
  const keyWatch = (e) => {
    if (e.key === "Insert") insDown = e.type === "keydown";
    if (["Alt", "Shift", "Control", "Insert"].includes(e.key)) send({ type: "keys-state", ...keyState(e) });
  };
  document.addEventListener("keydown", keyWatch, true);
  document.addEventListener("keyup", keyWatch, true);

  // Magnet links go to Klippo when it takes them (Options > Downloads > BitTorrent).
  document.addEventListener(
    "click",
    (e) => {
      if (!magnetCapture || e.button !== 0 || e.defaultPrevented) return;
      const a = e.target && e.target.closest && e.target.closest("a[href]");
      if (!a || !/^magnet:\?/i.test(a.href)) return;
      e.preventDefault();
      e.stopPropagation();
      const href = a.href;
      send({ type: "magnet", url: href }).then((r) => {
        // Klippo did not take it: the browser opens the link as before.
        if (!r || !r.ok) location.href = href;
      });
    },
    true
  );
  window.addEventListener("pagehide", () => {
    drmAssist = false;
    if (drmAssistTimer) {
      clearInterval(drmAssistTimer);
      drmAssistTimer = 0;
    }
    globalThis.KlippoDrmCapture?.release();
  });
  // A page restored from the back-forward cache doesn't rerun this script.
  function scanReadyMedia() {
    watchInsertions(document);
    for (const media of discover()) {
      if (media.readyState >= 1) report(media, true);
    }
  }
  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", scanReadyMedia, { once: true });
  else scanReadyMedia();
  window.addEventListener("pageshow", e => {
    if (!e.persisted) return;
    items = [];
    receivedUpdate = false;
    for (const media of discover()) {
      reported.delete(media);
      if (media.readyState >= 1) report(media, true);
    }
    loadPanelConfig();
    loadMedia();
  });

  // klippo:youtube-start (left out of the Chrome Web Store package)
  // ---- YouTube: youtube_main.js reads the player's stream list in the page ----

  if (/(^|\.)youtube(-nocookie)?\.com$/i.test(location.hostname)) {
    // Ask until the stream list comes: the page script can load after this
    // script, and the player can need some seconds for a new video. Each ask
    // that gets no list (or no answer) arms the next one.
    let infoTimer = 0;
    let tries = 0;
    const poll = (ms) => {
      clearTimeout(infoTimer);
      infoTimer = setTimeout(() => {
        window.postMessage({ klippo: "youtube-request" }, location.origin);
        tries++;
        if (tries < 60) poll(tries < 12 ? 250 : 1000);
      }, ms);
    };
    const askInfo = (ms) => {
      tries = 0;
      poll(ms);
    };
    window.addEventListener("message", (e) => {
      const d = e.source === window && e.data;
      if (!d || d.klippo !== "youtube") return;
      if (d.kind === "info") {
        if (d.info) {
          clearTimeout(infoTimer); // the list is here: no more asks
          send({ type: "youtube-info", info: d.info });
        }
        send({ type: "youtube-ad", ad: !!d.ad });
      } else if (d.kind === "changed") {
        askInfo(0);
      } else if (d.kind === "ad") {
        send({ type: "youtube-ad", ad: !!d.ad });
      }
    });
    document.addEventListener("play", () => askInfo(100), true);
    try {
      // Firefox (Manifest V2) has no MAIN-world content scripts: add the script to the page.
      if (api.runtime.getManifest().manifest_version === 2) {
        const s = document.createElement("script");
        s.src = api.runtime.getURL("youtube_main.js");
        s.onload = () => s.remove();
        (document.head || document.documentElement).append(s);
      }
    } catch (e) {}
    askInfo(0);
  }
  // klippo:youtube-end
  function loadMedia() {
    send({ type: "get-media" }).then(resp => {
      const identified = frameId === null && Number.isInteger(resp?.frameId);
      if (Number.isInteger(resp?.frameId)) frameId = resp.frameId;
      // A stream update can arrive before an iframe learns its own ID.
      // Apply that newer list as soon as its frame can be matched.
      if (receivedUpdate && identified) {
        const latest = items;
        items = [];
        setItems(latest);
      } else if (!receivedUpdate && Array.isArray(resp?.items)) setItems(resp.items);
      else schedule();
    });
  }
  loadMedia();
})();
