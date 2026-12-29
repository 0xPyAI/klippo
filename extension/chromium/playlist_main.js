// Page world, early enough for players initialized before DOMContentLoaded.
// Observe only successful GET responses the player itself received. Do not
// change a request, consume the original response, or use extension APIs.
(() => {
  if (/(^|\.)(?:youtube(?:-nocookie)?|googlevideo)\.com$/i.test(location.hostname)) return;
  const LIMIT = 512 * 1024;
  const eventName = "klippo-playlist-response";
  const sent = new Map();
  let reading = 0;
  window.addEventListener?.("pagehide", clear);

  function address(value) {
    try {
      const url = new URL(value, document.baseURI);
      if (!/^https?:$/.test(url.protocol) || url.username || url.password || url.href.length > 8192 ||
          /(^|\.)googlevideo\.com$/i.test(url.hostname)) return "";
      url.hash = "";
      return url.href;
    } catch { return ""; }
  }

  // Optional source lists. Parse known video fields, never copy a JSON body
  // or walk unrelated properties. Only the toolbar can check a suggestion.
  const sources = new Map();
  const JSON_LIMIT = 256 * 1024;
  const HEAD = 65536;
  const origins = new WeakMap();
  const responses = new WeakMap();
  const binaryReads = new WeakMap();
  const objects = new Map();
  const playlists = new Map();
  const buffers = new WeakMap();
  let scope = location.href;

  function clear() {
    for (const cache of [sent, sources, objects, playlists]) cache.clear();
    scope = location.href;
  }
  function bounded(cache, key, value, max) {
    cache.delete(key);
    cache.set(key, value);
    if (cache.size > max) cache.delete(cache.keys().next().value);
  }

  function configuration(data, base, output) {
    const direct = /^(?:file|src|url|contentUrl|video_?url|hls_?url|dash_?url|playback_?url|manifest_?url|mp4|hls|dash|progressive)$/i;
    const groups = /^(?:data|props|pageProps|config|player|playerConfig|media|videos?|sources?|playback|stream(?:s|ingData)?|formats|files|playlist|renditions|variants|hls|dash|progressive)$/i;
    let remaining = 192;
    function add(value, type) {
      if (typeof value !== "string" || !value.trim() || value.length > 8192 || output.size >= 16) return;
      let url;
      try { url = address(new URL(value, base).href); } catch { return; }
      if (!url || url === base) return;
      const label = typeof type === "string" ? type.split(";")[0].trim().toLowerCase() : "";
      const mime = ({ hls: "application/vnd.apple.mpegurl", dash: "application/dash+xml",
        mp4: "video/mp4", webm: "video/webm" })[label] || label;
      if (typeof mime !== "string") return;
      if (!/\.(?:m3u8?|mpd|m4v|mp4|webm|mov|mkv|ogv)(?:$|\?)/i.test(url.split("?")[0]) &&
          !/^(?:video\/(?:mp4|webm|ogg|quicktime)|application\/(?:dash\+xml|vnd\.apple\.mpegurl|x-mpegurl))$/.test(mime)) return;
      output.set(url, { url, mime: mime.slice(0, 96), time: Date.now() });
    }
    function visit(obj, depth, video) {
      if (!obj || depth > 7 || remaining-- < 1 || output.size >= 16) return;
      if (Array.isArray(obj)) {
        for (const child of obj.slice(0, 32)) visit(child, depth + 1, video);
        return;
      }
      if (typeof obj === "string" && video) { add(obj); return; }
      if (typeof obj !== "object" || obj.drm || obj.encrypted || obj.has_drm || obj.licenseUrl || obj.keySystems) return;
      const type = obj.mimeType || obj.type || obj.mime;
      let checked = 0;
      for (const key in obj) {
        if (checked++ >= 48 || remaining <= 0) break;
        if (!Object.prototype.hasOwnProperty.call(obj, key)) continue;
        const value = obj[key];
        if (direct.test(key) && typeof value === "string" &&
            (video || !/^(?:src|file|url)$/i.test(key) || typeof type === "string" && /^(video|application)/i.test(type))) {
          add(value, type || (/^(?:hls|dash|mp4)(?:_?url)?$/i.test(key) ? key.replace(/_?url$/i, "") : ""));
        } else if (groups.test(key)) {
          visit(value, depth + 1, video || !/^(?:data|props|pageProps|config)$/i.test(key));
        }
      }
    }
    visit(data, 0, false);
  }

  function readConfig(data, url) {
    if (scope !== location.href) clear();
    try {
      if (typeof data === "string" && data.length <= JSON_LIMIT) data = JSON.parse(data);
      if (typeof data !== "object") return;
      const output = new Map();
      configuration(data, url, output);
      for (const [key, value] of output) bounded(sources, key, value, 16);
    } catch {}
  }

  window.addEventListener?.("klippo-read-config", () => {
    if (scope !== location.href) clear();
    let left = JSON_LIMIT, count = 0;
    const output = new Map();
    const selector = 'script[type="application/json" i], video[data-setup], video-js[data-setup], [data-player-config]';
    for (const node of document.querySelectorAll(selector)) {
      if (count++ >= 20 || left <= 0 || output.size >= 16) break;
      const text = node.localName === "script" ? node.textContent :
        node.getAttribute("data-setup") || node.getAttribute("data-player-config");
      if (!text || text.length > left) continue;
      left -= text.length;
      try { configuration(JSON.parse(text), document.baseURI, output); } catch {}
    }
    for (const [key, entry] of sources) {
      if (Date.now() - entry.time < 120000) output.set(key, entry);
      else sources.delete(key);
    }
    if (output.size) window.dispatchEvent(new CustomEvent("klippo-config-list", {
      detail: JSON.stringify([...output.values()].slice(0, 16)),
    }));
  });

  function inspectMode(url, mime, length, status, range) {
    if (!url || ![200, 206].includes(status) || status === 206 && !/^bytes 0-/i.test(range || "")) return "";
    const type = (mime || "").split(";")[0].trim().toLowerCase();
    const path = url.split("?")[0];
    if (/\.(?:ts|m4s|cmfv|cmfa|m4f|vtt|srt|ttml|key)$/i.test(path)) return "";
    if (status === 200 && /^application\/(?:[a-z0-9.-]+\+)?json$/.test(type) && !(Number(length) > JSON_LIMIT) &&
        /(?:player|config|playback|video|stream|manifest|source|media|playlist|watch|episode|lesson|graphql)/i.test(path)) return "json";
    if (/^(?:(?:application|binary)\/octet-stream|application\/(?:mp4|force-download))?$/.test(type) &&
        !/\.[a-z0-9]{1,5}$/i.test(path) && !/[?&](?:mime|type|format)=(?:audio|video|hls|dash|m3u)/i.test(url)) return "binary";
    return status === 200 && candidate(url, type, length) ? "playlist" : "";
  }

  // Only a compact signature crosses worlds. Never forward any binary data
  // and never treat an init fragment, a poster, or a key as a complete file.
  function videoSignature(request, url, mime) {
    window.dispatchEvent(new CustomEvent("klippo-video-signature", { detail: JSON.stringify({ request, url, mime }) }));
  }

  function binarySignature(bytes, size, tail) {
    if (bytes.length < 12) return "";
    const mp4 = bytes[4] === 102 && bytes[5] === 116 && bytes[6] === 121 && bytes[7] === 112;
    const webm = bytes[0] === 26 && bytes[1] === 69 && bytes[2] === 223 && bytes[3] === 163;
    if (!mp4 && !webm) return "";
    const head = new TextDecoder("latin1").decode(bytes);
    if (/(?:encv|enca|pssh|schm.{4}(?:cenc|cbcs))/.test(head)) return "";
    if (webm) return !head.split("\x1fC\u00b6u")[0].includes("\x50\x35") && /webm|matroska/.test(head) && /V_(?:VP[89]|AV1|MPEG)/.test(head) &&
      head.includes("\x1fC\u00b6u") ? "video/webm" : "";
    if (/(?:avif|heic|heix|mif1|avis|msdh|cmf[asv])/.test(head.slice(8, 16))) return "";
    const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    let movie = false, payload = false;
    for (let i = 0, n = 0; i + 8 <= bytes.length && n++ < 32;) {
      const length = view.getUint32(i);
      if (length < 8 || size && i + length > size) break;
      const type = head.slice(i + 4, i + 8);
      if (type === "moof" || type === "styp") return "";
      if (type === "moov") movie = head.slice(i + 8, i + length).includes("vide");
      if (type === "mdat" && length > 8) {
        payload = true;
        if (tail && !movie && i + length >= bytes.length && i + length + 8 <= size) tail.offset = i + length;
      }
      i += length;
    }
    return movie && payload ? "video/mp4" : "";
  }

  // A progressive MP4 can store moov after a large mdat. Only when
  // the player itself requested a complete buffer or Blob can we look
  // there. Follow the box length, never scan or fetch the media payload.
  async function inspectTail(request, url, value) {
    const size = value?.byteLength || value?.size;
    if (!Number.isSafeInteger(size) || size <= HEAD || reading >= 4) return;
    reading++;
    try {
      const read = async at => value instanceof Blob ?
        new Uint8Array(await value.slice(at, at + HEAD).arrayBuffer()) :
        new Uint8Array(value, at, Math.min(size - at, HEAD));
      const tail = {};
      if (binarySignature(await read(0), size, tail) || !tail.offset) return;
      const bytes = await read(tail.offset);
      const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
      const text = new TextDecoder("latin1").decode(bytes);
      for (let i = 0; i + 8 <= bytes.length;) {
        const length = view.getUint32(i);
        if (length < 8 || tail.offset + i + length > size) return;
        const type = text.slice(i + 4, i + 8);
        if (type === "moov") {
          const metadata = text.slice(i + 8, i + length);
          if (/hdlr[\s\S]{8}vide/.test(metadata) && !/(?:encv|enca|pssh|schm.{4}(?:cenc|cbcs))/.test(metadata)) {
            videoSignature(request, url, "video/mp4");
          }
          return;
        }
        if (!["free", "skip", "wide"].includes(type)) return;
        i += length;
      }
    } finally { reading--; }
  }

  function examine(request, url, mode, value, length) {
    const bytes = typeof value === "string" ? null : new Uint8Array(value);
    if (mode === "binary" && bytes) {
      const mime = binarySignature(bytes.subarray(0, HEAD), Number(length));
      if (mime) {
        videoSignature(request, url, mime);
        return;
      }
    }
    if (mode === "json") {
      if (bytes && bytes.length > JSON_LIMIT) return;
      readConfig(bytes ? new TextDecoder().decode(bytes) : value, url);
    } else if (mode !== "binary" || !length || Number(length) <= LIMIT) {
      publish(request, url, value);
    }
  }

  function candidate(url, mime, length) {
    if (!url || Number(length) > LIMIT) return false;
    const path = url.split("?")[0];
    if (/\.(?:m4s|cmfv|cmfa|m4f|ts|vtt|ttml|srt)$/i.test(path)) return false;
    const type = (mime || "").split(";")[0].trim().toLowerCase();
    if (/^(?:application|audio)\/(?:x-|vnd\.apple\.)?mpegurl$/.test(type) ||
        type === "application/dash+xml" || type === "video/vnd.mpeg.dash.mpd") return true;
    if (/^video\/|^audio\//.test(type)) return /\.(?:m3u8?|mpd)$/i.test(path);
    if (/^(?:text\/(?:plain|xml)|application\/xml)$/.test(type)) return true;
    if (/^(?:application\/octet-stream|binary\/octet-stream)?$/.test(type)) {
      return !/\.(?:mp4|webm|mov|m4a|aac|mp3|ogg|png|jpe?g|gif|pdf|zip|json|js|css)$/i.test(path);
    }
    return false;
  }

  // Only relay the fields Klippo reads. Omit keys, licenses, subtitles,
  // segment query strings, unrelated XML elements, comments and titles.
  function compact(text) {
    const head = text.slice(0, 2048).trimStart();
    if (/^#EXTM3U(?:\s|$)/.test(head) && /^#EXT-X-(?:STREAM-INF|TARGETDURATION|MEDIA-SEQUENCE|PART-INF|ENDLIST|I-FRAME-STREAM-INF)\b/m.test(text)) {
      const lines = ["#EXTM3U"];
      let variant = false;
      for (const raw of text.split(/\r?\n/)) {
        const line = raw.trim();
        if (!line) continue;
        if (!line.startsWith("#")) {
          lines.push(variant ? line : line.split(/[?#]/)[0]);
          variant = false;
        } else if (line.startsWith("#EXT-X-DEFINE:")) {
          lines.push(line);
        } else if (/^#EXT-X-STREAM-INF:/.test(line)) {
          variant = true;
          lines.push(line);
        } else if (/^#EXT-X-(?:SESSION-)?KEY:/.test(line)) {
          const method = /[:,]METHOD=([A-Z0-9-]+)/i.exec(line)?.[1];
          if (method !== "NONE" && !(method === "AES-128" && !/KEYFORMAT=(?!"identity")/i.test(line))) {
            lines.push(line.split(":")[0] + ":METHOD=SAMPLE-AES");
          }
        } else if (/^#EXT-X-MEDIA:/.test(line) && /[:,]TYPE=AUDIO(?:,|$)/.test(line)) lines.push(line);
        else if (/^#EXT-X-MAP:/.test(line)) lines.push(line.replace(/(URI="[^"?]*)\?[^"]*/i, "$1"));
        else if (/^#EXTINF:/.test(line)) lines.push(line.split(",")[0] + ",");
        else if (/^#EXT-X-(?:ENDLIST|PLAYLIST-TYPE|TARGETDURATION|BYTERANGE|MEDIA-SEQUENCE|PART-INF)\b/.test(line)) lines.push(line);
        if (lines.length > 16000) return "";
      }
      // Keep only definitions needed by a visible rendition. Private key
      // URLs and unused definitions must stay inside the page.
      const used = new Set();
      let next = false;
      for (const line of lines) {
        if (next && !line.startsWith("#") || /^#EXT-X-(?:STREAM-INF|MEDIA):/.test(line)) {
          for (const m of line.matchAll(/\{\$([a-zA-Z0-9_-]+)\}/g)) used.add(m[1]);
        }
        if (!line.startsWith("#")) next = false;
        if (line.startsWith("#EXT-X-STREAM-INF:")) next = true;
      }
      // A definition can depend on earlier definitions. Walk backwards
      // so dependencies are included without exposing unrelated values.
      const keyOf = line => /[:,]\s*(?:NAME|QUERYPARAM)="([^"]+)"/.exec(line)?.[1];
      for (let i = lines.length - 1; i >= 0; i--) {
        const line = lines[i];
        if (!line.startsWith("#EXT-X-DEFINE:") || !used.has(keyOf(line))) continue;
        for (const m of line.matchAll(/\{\$([a-zA-Z0-9_-]+)\}/g)) used.add(m[1]);
      }
      return lines.filter(line => !line.startsWith("#EXT-X-DEFINE:") || used.has(keyOf(line))).join("\n");
    }
    const xml = head.replace(/^<\?xml[^>]*>/i, "").replace(/<!--[\s\S]*?-->/g, "").trimStart();
    if (!/^<(?:\w+:)?MPD(?:\s|>)/.test(xml)) return "";
    const result = [];
    for (const match of text.matchAll(/<(\/?)(?:\w+:)?(MPD|Period|AdaptationSet|Representation|Role|ContentProtection|SegmentTemplate|SegmentList)\b([^>]*)>/g)) {
      const [, end, name, attrs] = match;
      if (end) result.push("</" + name + ">");
      else {
        const fields = attrs.match(/\s(?:type|start|duration|mediaPresentationDuration|contentType|mimeType|width|height|bandwidth|codecs|lang|value)\s*=\s*(?:"[^"]*"|'[^']*')/g);
        result.push("<" + name + (name === "ContentProtection" ? "" : (fields || []).join("")) + (attrs.endsWith("/") ? "/>" : ">"));
      }
      if (result.length > 4000) return "";
    }
    return result.join("");
  }

  // Correlate the bytes a player consumed with requests already visible
  // to the browser. Weak keys keep neither the buffers nor the player alive.
  const mediaOwners = new WeakMap();
  function linkSegments(text, base) {
    if (!text.startsWith("#EXTM3U")) return;
    const master = text.includes("#EXT-X-STREAM-INF:");
    let variant = false;
    for (const raw of text.split(/\r?\n/)) {
      const line = raw.trim();
      if (!line) continue;
      if (line.startsWith("#")) {
        if (line.startsWith("#EXT-X-STREAM-INF:")) variant = true;
        continue;
      }
      if ((!master || variant) && !line.includes("{$") && line.length <= 8192) {
        try {
          const url = address(new URL(line, base).href);
          if (url) bounded(playlists, url, base, 384);
        } catch {}
      }
      variant = false;
    }
  }

  function matchVideo(video) {
    if (!video || video.localName !== "video" || video.mediaKeys) return;
    const entry = objects.get(video.currentSrc || video.src);
    let url = entry?.source;
    for (let i = 0; i < 3 && playlists.has(url); i++) url = playlists.get(url);
    if (!url && video.currentSrc?.startsWith("blob:")) {
      // Only read an existing player. Do not create a player or call play().
      try {
        const root = video.closest?.(".video-js");
        const api = root && window.videojs?.getPlayer?.(root);
        url = api?.currentSource?.()?.src || video.hls?.url || video.player?.getAssetUri?.();
      } catch {}
      if (!url) {
        try {
          const root = video.closest?.(".jwplayer");
          if (root?.id) url = window.jwplayer?.(root.id)?.getPlaylistItem?.()?.file;
        } catch {}
      }
    }
    if (url || entry) {
      const detail = JSON.stringify({ url: url && address(url), kind: entry?.kind });
      video.dispatchEvent(new CustomEvent("klippo-player-owner", { detail }));
    }
  }

  window.addEventListener?.("klippo-identify-player", e => matchVideo(e.composedPath()[0]), true);
  try {
    const native = URL.createObjectURL;
    if (typeof native === "function" && typeof Blob !== "undefined" && typeof HTMLVideoElement !== "undefined") {
      URL.createObjectURL = function createObjectURL(value) {
        const id = Reflect.apply(native, this, arguments);
        try {
          if (scope !== location.href) clear();
          if (value instanceof Blob) {
            bounded(objects, id, { kind: "blob", source: origins.get(value) }, 64);
          } else if (typeof MediaSource !== "undefined" && value instanceof MediaSource) {
            const entry = { kind: "stream" };
            mediaOwners.set(value, entry);
            bounded(objects, id, entry, 64);
          }
        } catch {}
        return id;
      };
    }
  } catch {}
  for (const method of ["blob", "arrayBuffer"]) {
    try {
      const original = Response.prototype[method];
      if (typeof original !== "function") continue;
      Response.prototype[method] = function () {
        const result = Reflect.apply(original, this, arguments);
        const url = responses.get(this);
        const request = binaryReads.get(this);
        if (url) result.then(value => {
          origins.set(value, url);
          if (request) return inspectTail(request, url, value);
        }).catch(() => {});
        return result;
      };
    } catch {}
  }
  try {
    const add = MediaSource.prototype.addSourceBuffer;
    const append = SourceBuffer.prototype.appendBuffer;
    MediaSource.prototype.addSourceBuffer = function addSourceBuffer(mime) {
      const buffer = Reflect.apply(add, this, arguments);
      if (typeof mime === "string" && /^video\//i.test(mime)) buffers.set(buffer, this);
      return buffer;
    };
    SourceBuffer.prototype.appendBuffer = function appendBuffer(data) {
      const result = Reflect.apply(append, this, arguments);
      try {
        const owner = mediaOwners.get(buffers.get(this));
        const url = origins.get(data) || origins.get(data?.buffer);
        // An unrecognized transport fragment cannot become a direct source.
        if (owner && url && (playlists.has(url) || /\.(mp4|webm|mov)(?:$|\?)/i.test(url))) owner.source = url;
      } catch {}
      return result;
    };
  } catch {}

  function publish(request, url, value) {
    if (!request || !url || !value) return;
    const size = typeof value === "string" ? value.length : value.byteLength;
    if (!size || size > LIMIT) return;
    const body = typeof value === "string" ? value : new TextDecoder().decode(value);
    const text = compact(body);
    if (!text || text.length > LIMIT) return;
    if (scope !== location.href) clear();
    linkSegments(body.trimStart(), url);
    const now = Date.now();
    // Let a live playlist close or signal protection even during a burst.
    const final = text.includes("#EXT-X-ENDLIST") || text.includes("METHOD=SAMPLE-AES") ||
      text.includes("<ContentProtection") || text.startsWith("<MPD") && !/\btype\s*=\s*["']dynamic["']/i.test(text.slice(0, text.indexOf(">")));
    if (!final && now - (sent.get(url) || 0) < 1500) return;
    sent.set(url, now);
    if (sent.size > 32) sent.delete(sent.keys().next().value);
    const detail = JSON.stringify({ request, url, text });
    window.dispatchEvent(new CustomEvent(eventName, { detail }));
  }

  async function readCopy(request, response) {
    if (!request || ![200, 206].includes(response?.status) || !response.body) return;
    const url = address(response.url);
    if (!url) return;
    responses.set(response, url);
    const range = response.headers.get("content-range");
    const length = response.status === 206 ? /\/(\d+)$/.exec(range)?.[1] : response.headers.get("content-length");
    const mode = inspectMode(url, response.headers.get("content-type"), length, response.status, range);
    if (reading >= 4 || !mode || /^attachment\b/i.test(response.headers.get("content-disposition") || "")) return;
    if (mode === "binary" && response.status === 200) binaryReads.set(response, request);
    const reader = response.clone().body.getReader();
    reading++;
    let stopped = false;
    const stop = () => {
      stopped = true;
      reader.cancel().catch(() => {});
    };
    const timer = setTimeout(stop, 2500);
    try {
      const max = mode === "json" ? JSON_LIMIT : LIMIT;
      let data = new Uint8Array(Math.min(HEAD, Number(length) || 4096));
      let size = 0;
      let binary = false;
      while (!stopped) {
        const part = await reader.read();
        if (part.done) {
          if (!stopped) examine(request, url, mode, data.subarray(0, size), length);
          return;
        }
        const end = size + part.value.length;
        const take = Math.min(end, mode === "binary" && (binary || size < 16) ? HEAD : max);
        if (take > data.length) {
          const expanded = new Uint8Array(Math.min(max, Math.max(take, data.length * 2)));
          expanded.set(data);
          data = expanded;
        }
        data.set(part.value.subarray(0, take - size), size);
        if (size < 16 && take >= 16) {
          const prefix = new TextDecoder().decode(data.subarray(0, 16)).trimStart();
          binary = mode === "binary" && !/^(?:#EXTM3U|<)/.test(prefix);
          if (binary && !(data[0] === 26 || (data[4] === 102 && data[5] === 116))) return;
          if (mode === "playlist" && !/^(?:#EXTM3U|<)/.test(prefix)) return;
        }
        if (binary && take === HEAD) {
          examine(request, url, mode, data.subarray(0, HEAD), length);
          return;
        }
        if (end > max) return;
        // A large first chunk can turn out to be text after looking at the prefix.
        if (end > take) {
          const expanded = new Uint8Array(end);
          expanded.set(data.subarray(0, size));
          expanded.set(part.value, size);
          data = expanded;
        }
        size = end;
      }
    } finally {
      clearTimeout(timer);
      stop();
      reading--;
    }
  }

  // Keep the native promise, its response object, and the caller's exception
  // behavior. A locked body or frozen prototype just disables this fallback.
  try {
    const original = window.fetch;
    if (typeof original === "function") window.fetch = function fetch(input, init) {
      const promise = Reflect.apply(original, this, arguments);
      try {
        if (String(init?.method || input?.method || "GET").toUpperCase() === "GET") {
          const request = address(input?.url || input);
          promise.then(resp => readCopy(request, resp)).catch(() => {});
        }
      } catch {}
      return promise;
    };
  } catch {}

  try {
    const proto = XMLHttpRequest.prototype;
    const open = proto.open;
    const pending = new WeakMap();
    function loaded() {
      try {
        const request = pending.get(this);
        if (!request || ![200, 206].includes(this.status) || !["", "text", "arraybuffer", "blob", "json"].includes(this.responseType)) return;
        const url = address(this.responseURL);
        if (!url) return;
        const range = this.getResponseHeader("content-range");
        const length = this.status === 206 ? /\/(\d+)$/.exec(range)?.[1] : this.getResponseHeader("content-length");
        const mode = inspectMode(url, this.getResponseHeader("content-type"), length, this.status, range);
        if (["blob", "arraybuffer"].includes(this.responseType) && this.response) origins.set(this.response, url);
        if (!mode || /^attachment\b/i.test(this.getResponseHeader("content-disposition") || "")) return;
        if (mode === "binary" && this.status === 200 && ["blob", "arraybuffer"].includes(this.responseType)) {
          inspectTail(request, url, this.response).catch(() => {});
        }
        if (this.responseType === "json") {
          if (mode === "json") readConfig(this.response, url);
        } else if (this.responseType === "blob") {
          const blob = this.response;
          if (blob && (blob.size <= LIMIT || mode === "binary") && reading < 4) {
            reading++;
            const part = blob.size > LIMIT ? blob.slice(0, HEAD) : blob;
            part.arrayBuffer().then(value => examine(request, url, mode, value, length || blob.size))
              .catch(() => {}).finally(() => reading--);
          }
        } else examine(request, url, mode, this.response, length);
      } catch {}
    }
    proto.open = function openRequest(method, url) {
      const result = Reflect.apply(open, this, arguments);
      try {
        if (!pending.has(this)) this.addEventListener("load", loaded, true);
        pending.set(this, String(method).toUpperCase() === "GET" ? address(url) : "");
      } catch {}
      return result;
    };
  } catch {}
})();
