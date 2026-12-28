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
  const dismissed = new WeakMap(); // video -> playlist, which can change between lessons
  const reported = new WeakMap();
  const videos = document.getElementsByTagName("video");
  const hlsPlayers = document.getElementsByTagName("hls-video");
  const watchedRoots = new WeakSet();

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
    .media-bar .close { flex: none; width: 25px; padding: 0; justify-content: center; font-size: 16px; line-height: 1; }
    .mini .media-bar .main { padding-inline: 4px; gap: 4px; }
    .menu {
      position: absolute; top: calc(100% + 6px); width: min(342px, 100vw - 16px); overflow: auto;
      padding: 5px; scrollbar-width: thin; overscroll-behavior: contain;
    }
    .menu.above { top: auto; bottom: calc(100% + 6px); }
    .heading { padding: 6px 10px 9px; margin-bottom: 3px; border-bottom: 1px solid var(--stroke);
               font-weight: 600; font-size: 12px; color: var(--muted); }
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
  bar.append(main, close);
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

  function httpSrc(video) {
    const src = video && (video.currentSrc || video.src);
    return src && /^https?:/i.test(src) ? src : "";
  }

  // <hls-video> keeps the native video in an open shadow root. Listen
  // there too since play and metadata events need not cross that boundary.
  function hlsVideo(player) {
    const root = player.shadowRoot;
    if (!root) return null;
    if (!watchedRoots.has(root)) {
      watchMedia(root);
      watchedRoots.add(root);
    }
    return root.querySelector("video");
  }

  // Both collections are live, including players added after document_start.
  // Avoid a document-wide scan or mutation observer on ordinary pages.
  function playerVideos() {
    if (!hlsPlayers.length) return videos;
    const all = [...videos];
    for (const player of hlsPlayers) {
      const video = hlsVideo(player);
      if (video) all.push(video);
    }
    return all;
  }

  // The internal video usually plays a blob. Associate the player with its
  // declared playlist and only the renditions belonging to that playlist.
  function hlsPlaylist(video) {
    const player = video?.getRootNode().host;
    if (player?.localName !== "hls-video") return null;
    const src = player.getAttribute("src") || video.querySelector("source[src]")?.src;
    if (!src) return "";
    if (reported.get(video) === src) return src; // already normalized on a previous frame
    try {
      const url = new URL(src, video.baseURI);
      if (!/^https?:$/.test(url.protocol) || url.username || url.password) return "";
      url.hash = "";
      return url.href;
    } catch (e) {
      return "";
    }
  }

  function matchesPlaylist(item, playlist) {
    return item.kind === "hls" && (item.url === playlist || item.masterUrl === playlist);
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

  function loadPanelConfig() {
    send({ type: "get-panel-config" }).then((resp) => {
      magnetCapture = !!(resp && resp.magnet);
      if (resp && resp.panel) {
        panelCfg = resp.panel;
        wrap.classList.toggle("mini", !!panelCfg.mini);
        linksWrap.classList.toggle("mini", !!panelCfg.links_mini);
        render();
        schedule();
      }
    });
  }

  /** Site names: separated by spaces, * is a wildcard; "site.com" also covers its subdomains. */
  function siteMatches(patterns) {
    const host = location.hostname.toLowerCase();
    return (patterns || []).some((p) => {
      p = String(p).trim().toLowerCase();
      if (!p) return false;
      if (!p.includes("*")) return host === p || host.endsWith("." + p) || location.href.toLowerCase().startsWith(p);
      const re = new RegExp("^" + p.split("*").map((s) => s.replace(/[.+?^${}()|[\]\\/]/g, "\\$&")).join(".*") + "$");
      return re.test(host) || re.test(location.href.toLowerCase());
    });
  }

  function typeOfUrl(url) {
    try {
      const m = /\.([a-z0-9]{1,5})$/i.exec(new URL(url).pathname);
      return m ? m[1].toLowerCase() : "";
    } catch (e) {
      return "";
    }
  }

  /** The checked file types, the minimum size and protected content. */
  function allowed(item) {
    const cfg = panelCfg;
    if (!cfg) return true;
    if (item.disabled && !cfg.protected) return false;
    if (item.type && Array.isArray(cfg.types) && !cfg.types.includes(item.type)) return false;
    if (item.size && cfg.min_size && item.size < cfg.min_size) return false;
    return true;
  }

  function choices() {
    const playlist = hlsPlaylist(target);
    if (playlist !== null) {
      if (!playlist) return [];
      return items.filter(i => matchesPlaylist(i, playlist) && allowed(i) && (!target.mediaKeys || i.disabled));
    }
    const found = items.filter(allowed);
    if (found.length) {
      // A page with many videos (an X timeline): offer the streams of this one.
      const ids = posterIds(target);
      const mine = ids.length ? found.filter((i) => ids.some((id) => (i.url || "").includes(id))) : [];
      return mine.length ? mine : found;
    }
    if (items.length) return [];
    const src = httpSrc(target);
    const own = src ? [{ key: src, url: src, text: "This video", fromElement: true, type: typeOfUrl(src) }] : [];
    return own.filter(allowed);
  }

  function wanted(now) {
    if (panelCfg && siteMatches(panelCfg.exceptions)) return false;
    if (!target || !target.isConnected || !choices().length) return false;
    if (dismissed.has(target) && dismissed.get(target) === hlsPlaylist(target)) return false;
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
      const v = videoAt(pointer.x, pointer.y);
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
    if (target && !target.isConnected) target = null;
  }

  function setTarget(video) {
    target = video;
    report(video);
    render();
  }

  function render() {
    const list = choices();
    const hasMenu = list.length > 1 || !!list[0]?.disabled || !!list[0]?.videoOnly;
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
      label.textContent = target && target.tagName === "AUDIO" ? "Download this audio" : "Download this video";
      main.title = list.length === 1 ? list[0].text : `${list.length} streams found`;
      main.setAttribute("aria-label", hasMenu ? "Choose a download with Klippo" : label.textContent);
    }
    // Mini mode shows the text only for a status ("Sent to Klippo").
    label.style.display = panelCfg && panelCfg.mini && Date.now() >= statusUntil ? "none" : "";
    if (menuOpen) fillMenu();
  }

  function fillMenu() {
    const focusedKey = root.activeElement?.streamKey;
    menu.replaceChildren(el("div", "heading", "Choose a download"));
    for (const item of choices()) {
      const row = el("button", "row");
      row.streamKey = item.key;
      const description = el("span", "", item.text);
      row.append(description);
      row.title = item.url;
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
    if (item.kind === "hls" && (!target?.isConnected || !choices().some(i => i.key === item.key && !i.disabled))) {
      render();
      schedule();
      return;
    }
    if (lastSend.key === item.key && Date.now() - lastSend.time < 4000) return;
    lastSend = { key: item.key, time: Date.now() };
    showStatus("Sending to Klippo…", "", 15000);
    const resp = await send({
      type: "download-media",
      key: item.key,
      videoOnly: item.videoOnly,
      url: item.fromElement ? item.url : undefined,
      poster: target?.poster || "",
      frameUrl: location.href,
    });
    if (resp && resp.ok) showStatus("Sent to Klippo", "ok", 2500);
    else showStatus((resp && resp.error) || "Klippo is not reachable", "err", 5000);
  }

  main.addEventListener("click", () => {
    const list = choices().filter((i) => !i.disabled);
    if (list.length === 1 && !list[0].videoOnly && choices().length === 1) download(list[0]);
    else if (menuOpen) closeMenu();
    else openMenu();
  });
  close.addEventListener("click", () => {
    if (target) dismissed.set(target, hlsPlaylist(target));
    hide();
  });

  // ---- page events ----

  function observedPlaylist(src) {
    if (typeOfUrl(src) !== "m3u8") return false;
    const entry = performance.getEntriesByName(src, "resource").at(-1);
    if (!entry || !["fetch", "xmlhttprequest", "video"].includes(entry.initiatorType)) return false;
    // Cross-origin timing entries may omit the status. Reject known errors
    // and login pages even if an older request to the same URL succeeded.
    if (entry.responseStatus >= 300) return false;
    const mime = (entry.contentType || "").split(";")[0].trim().toLowerCase();
    return !["text/html", "text/xml", "application/xml", "application/xhtml+xml", "application/json"].includes(mime) && !mime.endsWith("+json");
  }

  function report(video) {
    const playlist = hlsPlaylist(video);
    const src = playlist ?? httpSrc(video);
    if (!src || reported.get(video) === src) return;
    if (playlist) {
      if (items.some(i => matchesPlaylist(i, playlist))) {
        reported.set(video, src);
        return;
      }
      // A restored tab may have loaded its playlist before Klippo started.
      // Never probe arbitrary component attributes or offer a blob as a file.
      if (video.mediaKeys || !observedPlaylist(src)) return;
    }
    reported.set(video, src);
    send({
      type: "element-media",
      url: src,
      width: video.videoWidth || 0,
      height: video.videoHeight || 0,
      audio: video.tagName === "AUDIO",
      pageUrl: location.href,
    });
  }

  document.addEventListener(
    "pointermove",
    (e) => {
      if (!videos.length && !hlsPlayers.length && !target) return;
      pointer = { x: e.clientX, y: e.clientY };
      schedule();
    },
    { capture: true, passive: true }
  );
  // The script starts at document_start: <html> is there, the body is not.
  if (document.documentElement) document.documentElement.addEventListener("mouseleave", () => (pointer = null));

  function onMedia(e) {
    // Some components also forward the native events from the host.
    const media = e.target?.localName === "hls-video" ? hlsVideo(e.target) : e.target;
    if (!(media instanceof HTMLMediaElement)) return;
    if (media.tagName === "AUDIO") {
      report(media);
      return;
    }
    if (e.type === "loadedmetadata" && hlsPlaylist(media) === null) reported.delete(media);
    report(media);
    // Show on play, or as soon as a paused player with known streams is ready.
    if (e.type !== "play" && (!items.length || (target?.isConnected && target !== media))) return;
    if (!bigEnough(media.getBoundingClientRect())) return;
    if (!menuOpen) setTarget(media);
    shownUntil = Date.now() + SHOW_MS;
    schedule();
  }

  function watchMedia(root) {
    for (const type of ["play", "loadedmetadata"]) root.addEventListener(type, onMedia, true);
  }
  watchMedia(document);
  document.addEventListener("fullscreenchange", schedule);
  document.addEventListener(
    "keydown",
    (e) => {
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
    const grew = next.length > items.length;
    items = next;
    if (grew) {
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
  // Media that loaded before this script ran (a restored tab, or a script added to an open page).
  for (const media of document.querySelectorAll("video, audio")) {
    if (media.readyState >= 1) report(media);
  }
  for (const player of hlsPlayers) {
    const video = hlsVideo(player);
    if (video?.readyState >= 1) report(video);
  }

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
  send({ type: "get-media" }).then((resp) => {
    // A stream update can arrive while this initial snapshot is in flight.
    if (!receivedUpdate && resp && Array.isArray(resp.items)) setItems(resp.items);
  });
})();
