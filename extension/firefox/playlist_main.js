// Page world, early enough for players initialized before DOMContentLoaded.
// Only observe responses the player has already received. For POST consider
// only bounded player JSON, never the request body or a replayable endpoint.
// Do not change a request, consume the original response or use extension APIs.
(() => {
  if (/(^|\.)(?:youtube(?:-nocookie)?|googlevideo)\.com$/i.test(location.hostname)) return;
  const LIMIT = 512 * 1024;
  const eventName = "klippo-playlist-response";
  const sent = new Map();
  const revisions = new Map();
  const recentDash = new Map();
  let requestNumber = 0;
  let reading = 0, blobReads = 0, eventStreams = 0;
  window.addEventListener?.("pagehide", clear);
  const licenseSeen = new Map();

  // A DRM license request carries the CDM's SignedMessage protobuf (type 1 =
  // LICENSE_REQUEST starts 08 01 12), or its base64 form (CAES...).
  function licenseHeaders(value) {
    const out = {};
    const add = (k, v) => {
      if (Object.keys(out).length < 24 && typeof k === "string" && typeof v === "string" && k.length <= 128 && v.length <= 8192) out[k] = v;
    };
    try {
      if (!value) return out;
      if (typeof Headers === "function" && value instanceof Headers) value.forEach((v, k) => add(k, v));
      else if (Array.isArray(value)) for (const pair of value) { if (Array.isArray(pair)) add(pair[0], pair[1]); }
      else if (typeof value === "object") for (const [k, v] of Object.entries(value)) add(k, v);
    } catch {}
    return out;
  }

  function looksLikeLicenseBody(body) {
    try {
      if (!body) return false;
      let view = null;
      if (body instanceof ArrayBuffer) view = new Uint8Array(body);
      else if (ArrayBuffer.isView(body)) view = new Uint8Array(body.buffer, body.byteOffset, body.byteLength);
      if (view) return view.length >= 32 && view.length <= 8 * 1024 * 1024 && view[0] === 0x08 && view[1] === 0x01 && view[2] === 0x12;
      if (typeof body === "string") return body.length <= 8 * 1024 * 1024 && /(?:^|["=:,\s])CAES[A-Za-z0-9+/=_-]{40,}/.test(body);
      if (typeof URLSearchParams !== "undefined" && body instanceof URLSearchParams) {
        for (const [, v] of body) if (/^CAES[A-Za-z0-9+/=_-]{40,}$/.test(v)) return true;
      }
    } catch {}
    return false;
  }

  function announceLicense(url, headers) {
    const license = address(url);
    if (!license) return;
    const signature = license + "|" + JSON.stringify(headers);
    const now = Date.now();
    if (licenseSeen.has(signature) && now - licenseSeen.get(signature) < 30000) return;
    licenseSeen.set(signature, now);
    if (licenseSeen.size > 32) licenseSeen.delete(licenseSeen.keys().next().value);
    try {
      window.dispatchEvent(new CustomEvent("klippo-drm-license", { detail: JSON.stringify({ url: license, headers }) }));
    } catch {}
  }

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
  // Extend a sample only for a known ISO BMFF index or padding box.
  const INDEX_LIMIT = 4 * 1024 * 1024;
  const origins = new WeakMap();
  const watched = new WeakSet();
  const objects = new Map();
  const playlists = new Map();
  // Do not let a long list evict its own variant links or opening segments.
  const openings = new Map();
  const liveMaps = new Map();
  const buffers = new WeakMap();
  let scope = location.href, generation = 1;
  const activeReads = new Set();
  const SOURCE_LIMIT = 32;

  // Bind asynchronous work to the lesson that started it. A delayed body
  // or XHR must not repopulate the next lesson, even on an A → B → A trip.
  function pageStamp() {
    if (scope !== location.href) clear();
    return generation;
  }
  window.addEventListener?.("popstate", pageStamp);
  window.addEventListener?.("hashchange", pageStamp);
  window.navigation?.addEventListener?.("currententrychange", pageStamp);

  function clear() {
    generation++;
    for (const stop of activeReads) stop();
    for (const stop of channels) stop();
    for (const stop of activeIndexes) stop();
    for (const cache of [sent, revisions, recentDash, sources, objects, playlists, openings, liveMaps, definitions, templates, ranges, recentLengths]) cache.clear();
    scope = location.href;
  }
  function bounded(cache, key, value, max) {
    cache.delete(key);
    cache.set(key, value);
    if (cache.size > max) cache.delete(cache.keys().next().value);
  }

  // A completed, unencrypted single-file HLS stream can be saved from
  // the MP4 itself. Confirm a contiguous map and all media ranges here.
  // The worker still has to verify the video track and exact file size.
  function inlineMovie(lines, base, output, fields) {
    if (!lines.includes("#EXT-X-ENDLIST") || lines.some(s => /^#EXT-X-(?:GAP|PART|SKIP|DISCONTINUITY|DEFINE|STREAM-INF)\b/.test(s))) return;
    let file, end = 0, segments = 0, pending = false, range = "";
    function extend(value) {
      const m = /^(\d+)(?:@(\d+))?$/.exec(value || "");
      if (!m || !+m[1] || m[2] != null && +m[2] !== end || !end && m[2] == null) return false;
      end += +m[1];
      return Number.isSafeInteger(end);
    }
    for (const line of lines) {
      if (line.startsWith("#EXT-X-MAP:")) {
        if (file || pending || line.length > 16384) return;
        const attrs = fields(line);
        file = resolve(attrs.URI, base);
        if (!file || file === base || !extend(attrs.BYTERANGE)) return;
      } else if (line.startsWith("#EXTINF:")) {
        if (!file || pending) return;
        pending = true;
      } else if (line.startsWith("#EXT-X-BYTERANGE:")) {
        if (!pending || range) return;
        range = line.slice(17);
      } else if (line && !line.startsWith("#")) {
        if (!pending || resolve(line, base) !== file || !extend(range)) return;
        segments++;
        range = "";
        pending = false;
      }
    }
    if (!pending && segments && output.size < SOURCE_LIMIT) output.set(file, { url: file, mime: "video/mp4", fullBytes: end, time: Date.now() });
  }

  // Inline DASH has no address the desktop could request. A Location
  // can supply one. Otherwise accept only complete, standalone files
  // from a single static period, subject to a second, manual header check.
  function inlineDash(body, base, output) {
    if (/<!DOCTYPE|<!ENTITY|<(?:\w+:)?(?:ContentProtection|Protection|pssh|Laurl)\b/i.test(body)) return;
    // Parse literal CDATA only inside text nodes. Keep ampersands in
    // signed addresses literal and never interpret CDATA as XML tags.
    const safe = body.replace(/<!\[CDATA\[([\s\S]*?)\]\]>/g, (_, value) =>
      value.includes("<") || value.length > 8192 ? "<![CDATA[" : value.replace(/&/g, "&amp;"));
    if (safe.includes("<![CDATA[")) return;
    const xml = safe.replace(/<!--[\s\S]*?-->/g, "").replace(/^\s*<\?xml[^>]*>/i, "").trim();
    if (!/^<(?:\w+:)?MPD(?:\s|>)/.test(xml) || !/<\/(?:\w+:)?MPD\s*>$/.test(xml)) return;
    const decode = value => value.trim().replace(/&amp;/g, "&");
    const location = /<(?:\w+:)?Location\b[^>]*>([^<]{1,8192})<\/(?:\w+:)?Location>/.exec(xml);
    const manifest = location && resolve(decode(location[1]), base);
    if (manifest && manifest !== base && /(?:\.mpd|\/[^/.]+|\.(?:php|asp|aspx|ashx|cgi|jsp|do|svc|bin|dat))$/i.test(new URL(manifest).pathname)) {
      if (output.size < SOURCE_LIMIT) output.set(manifest, { url: manifest, mime: "application/dash+xml", time: Date.now() });
      return;
    }
    if (/\btype\s*=\s*["']dynamic["']|<(?:\w+:)?(?:SegmentTemplate|SegmentList|SegmentURL|SegmentTimeline)\b|\b(?:sourceURL|xlink:href)\s*=|\/guidelines\/(?:trickmode|thumbnail_tile)/i.test(xml)) return;
    const stack = [], pictures = [], sounds = [];
    let count = 0, periods = 0, expectsAudio = false;
    const finish = node => {
      if (node.tag !== "Representation") return;
      const url = node.base;
      if (!url || url === base || url.includes("$")) return;
      const path = new URL(url).pathname;
      const file = /\.(?:mp4|m4v|m4a|webm)$/i.test(path);
      if (!file && (!/^(?:audio|video)\/(?:mp4|webm)$/.test(node.mime) ||
          !/(?:\/[^/.]+|\.(?:php|asp|aspx|ashx|cgi|jsp|do|svc|bin|dat|blob|raw|file|asset|media|data|srv))$/i.test(path))) return;
      const webm = file ? /\.webm$/i.test(path) : node.mime.endsWith("/webm");
      if (node.kind === "audio" && !/\.m4v$/i.test(path)) sounds.push({ url, webm, lang: node.lang, role: node.role,
        codecs: node.codecs.slice(0, 64), bandwidth: node.rate });
      if (node.kind === "video" && !/\.m4a$/i.test(path)) pictures.push({ url, webm, rate: node.rate, height: node.height, muxed: node.muxed });
    };
    for (const m of xml.matchAll(/<(\/?)(?:\w+:)?(MPD|Period|AdaptationSet|Representation|ContentComponent|BaseURL|Role)\b([^>]*)>([^<]*)/g)) {
      if (++count > 2048 || stack.length > 5) return;
      const [, closing, tag, raw, text] = m;
      if (raw.length > 16384) return;
      const parent = stack.at(-1);
      if (tag === "Role") {
        const value = !closing && /\svalue\s*=\s*["']([a-z0-9_-]{1,64})["']/i.exec(raw)?.[1];
        if (parent && value) parent.role = value.toLowerCase();
        continue;
      }
      if (tag === "BaseURL") {
        if (!closing && parent && !parent.local) {
          parent.base = resolve(decode(text), parent.base);
          if (!parent.base) return;
          parent.local = true;
        }
        continue;
      }
      if (closing) {
        if (tag === "ContentComponent") continue;
        if (parent?.tag !== tag) return;
        finish(stack.pop());
        continue;
      }
      if (tag === "Period" && ++periods > 1) return;
      const fields = Object.fromEntries(Array.from(raw.matchAll(/\s(mimeType|contentType|codecs|bandwidth|height|lang)\s*=\s*(?:"([^"]*)"|'([^']*)')/g),
        a => [a[1], (a[2] ?? a[3]).toLowerCase()]));
      const codecs = fields.codecs || "";
      let kind = fields.contentType || fields.mimeType?.split("/")[0];
      if (!kind || kind === "application") {
        if (/^(?:mp4a|ac-3|ec-3|opus|vorbis|flac|alac)(?:\.|$)/.test(codecs)) kind = "audio";
        else if (/^(?:avc[13]|hev1|hvc1|av01|vp0?[89]|dvh1|dvhe)(?:\.|$)/.test(codecs) || Number(fields.height)) kind = "video";
        else kind = parent?.kind;
      }
      if (kind === "audio") expectsAudio = true;
      if (tag === "ContentComponent") {
        if (parent && kind) parent.kind = kind;
        continue;
      }
      const node = { tag, kind, base: parent?.base || base, rate: Number(fields.bandwidth) || 0, height: Number(fields.height) || parent?.height,
        mime: fields.mimeType || parent?.mime || "", codecs: codecs || parent?.codecs || "",
        lang: (fields.lang || parent?.lang || "").slice(0, 48), role: parent?.role || "",
        muxed: codecs ? /,\s*(?:mp4a|ac-3|ec-3|opus|vorbis|flac|alac)\b/.test(codecs) : parent?.muxed };
      if (raw.endsWith("/")) finish(node);
      else stack.push(node);
    }
    if (stack.length || periods !== 1) return;
    // Preserve bounded alternatives for the worker's language and role
    // preferences. Supply a sensible default for the page-only preview.
    const mix = a => a.role === "main" ? 3 : !a.role ? 2 :
      /^(?:commentary|description|descriptive|enhanced-audio-intelligibility)$/.test(a.role) ? 0 : 1;
    const good = a => /^(?:mp4a|opus)/.test(a.codecs);
    sounds.sort((a, b) => mix(b) - mix(a) || good(b) - good(a) || b.bandwidth - a.bandwidth);
    for (const video of pictures.sort((a, b) => b.rate - a.rate)) {
      if (output.size >= SOURCE_LIMIT) break;
      const choices = video.muxed ? [] : sounds.filter(a => a.webm === video.webm && a.url !== video.url &&
        new URL(a.url).origin === new URL(video.url).origin).slice(0, 16);
      const audio = choices[0]?.url;
      if (expectsAudio && !video.muxed && !audio) continue;
      output.set(video.url, { url: video.url, mime: video.webm ? "video/webm" : "video/mp4",
        dashFile: true, ...(video.height && { height: video.height }), ...(audio && { audio }), ...(choices.length > 1 && { audioChoices: choices }), time: Date.now() });
    }
  }

  // Inline masters have no retrievable URL of their own. Offer their
  // declared HTTP renditions for manual checking, never the JSON endpoint,
  // isolated segments, key URIs, or data/blob addresses.
  function inlineMaster(value, base, output) {
    if (typeof value !== "string" || value.length > JSON_LIMIT) return;
    let body = value.trim();
    if (/^data:/i.test(body)) {
      const header = /^data:(?:(?:application|audio)\/(?:vnd\.apple\.|x-)?mpegurl|application\/dash\+xml)(?:;charset=[\w-]+)?(;base64)?,/i.exec(body);
      if (!header) return;
      try {
        const payload = decodeURIComponent(body.slice(header[0].length));
        body = header[1] ? new TextDecoder("utf-8", { fatal: true }).decode(Uint8Array.from(atob(payload), c => c.charCodeAt(0))) : payload;
      } catch { return; }
    }
    if (body.trimStart().startsWith("<")) return inlineDash(body, base, output);
    if (!/^#EXTM3U(?:\s|$)/.test(body.trimStart()) ||
        /^[ \t]*#EXT-X-(?:(?:SESSION-)?KEY:|IMAGES-ONLY|I-FRAMES-ONLY)/m.test(body)) return;
    const lines = body.split(/\r?\n/).map(line => line.trim());
    const groups = new Map();
    // An addressless master cannot be opened by the desktop to look up a
    // companion later. Preserve the group for language and manual selection.
    const fields = line => Object.fromEntries(Array.from(line.slice(line.indexOf(":") + 1)
      .matchAll(/(?:^|,)\s*([\w-]+)\s*=\s*(?:"([^"]*)"|([^,]*))/g), m => [m[1], m[2] ?? m[3].trim()]));
    if (!lines.some(s => s.startsWith("#EXT-X-STREAM-INF:"))) return inlineMovie(lines, base, output, fields);
    for (const line of lines) {
      if (!line.startsWith("#EXT-X-MEDIA:") || line.length > 16384) continue;
      const row = fields(line), id = row["GROUP-ID"];
      if (row.TYPE !== "AUDIO" || !id || groups.size >= 64 && !groups.has(id)) continue;
      if (!groups.has(id)) groups.set(id, []);
      const tracks = groups.get(id);
      if (tracks.length >= 16) continue;
      const url = row.URI && !row.URI.includes("{$") && resolve(row.URI, base);
      if (row.URI != null && (!url || url === base)) continue;
      tracks.push({ url: url || "", lang: (row.LANGUAGE || "").slice(0, 48), name: (row.NAME || "").slice(0, 80),
        characteristics: (row.CHARACTERISTICS || "").slice(0, 256), isDefault: row.DEFAULT === "YES" });
    }
    let pending;
    for (const line of lines) {
      if (output.size >= SOURCE_LIMIT) break;
      if (!line) continue;
      if (line.startsWith("#EXT-X-STREAM-INF:")) {
        const row = line.length <= 16384 ? fields(line) : null;
        pending = row && (!row.CODECS || row.RESOLUTION || row.VIDEO ||
          !row.CODECS.split(",").every(c => /^(?:mp4a|ac-3|ec-3|opus|vorbis|flac|alac|mp3)(?:\.|$)/i.test(c.trim()))) ? row : null;
      } else if (!line.startsWith("#")) {
        const row = pending;
        pending = null;
        const url = row && !line.includes("{$") && resolve(line, base);
        if (!url || url === base) continue;
        const choices = (groups.get(row.AUDIO) || []).filter(t => !t.url ||
          t.url !== url && new URL(t.url).origin === new URL(url).origin);
        if (row.AUDIO && !choices.length) continue;
        const audio = (choices.find(t => t.isDefault) || choices[0])?.url;
        const height = Number(/^\d+x(\d+)$/i.exec(row.RESOLUTION)?.[1]);
        output.set(url, { url, mime: "application/vnd.apple.mpegurl", ...(audio && { audio }),
          ...(height && { height }), ...(choices.length > 1 && { audioChoices: choices }), time: Date.now() });
      }
    }
  }

  function decodeXml(s) {
    return s.replace(/&(quot|apos|lt|gt|amp|#38|#x26);/gi, (_, key) =>
      ({ quot: '"', apos: "'", lt: "<", gt: ">", amp: "&" })[key.toLowerCase()] || "&");
  }

  // Only direct item/entry enclosures qualify. Ignore embedded HTML,
  // descriptions, thumbnails, alternate pages and podcast sound tracks.
  function feedSources(xml, base) {
    const stack = [], sources = [];
    let count = 0, root = "";
    const clean = xml.replace(/<!\[CDATA\[[\s\S]*?\]\]>/g, "");
    if (clean.includes("<![CDATA[")) return;
    for (const [, close, qualified, raw] of clean.matchAll(/<(\/?)([\w.-]+(?::[\w.-]+)?)\b([^<>]*)>/g)) {
      if (++count > 8192 || stack.length > 32 || raw.length > 16384) return;
      const name = qualified.toLowerCase(), tag = name.split(":").at(-1);
      if (close) {
        if (stack.pop()?.name !== name) return;
        continue;
      }
      const attrs = Object.fromEntries(Array.from(raw.matchAll(/\s([\w:.-]+)\s*=\s*(?:"([^"]*)"|'([^']*)')/g),
        m => [m[1].toLowerCase(), decodeXml(m[2] ?? m[3])]));
      const parent = stack.at(-1);
      if (!parent) {
        if (root || !["rss", "feed", "asx"].includes(tag)) return;
        root = tag;
        const ns = attrs[name.includes(":") ? "xmlns:" + name.split(":")[0] : "xmlns"];
        if (root === "feed" && ns && !/^https?:\/\/www\.w3\.org\/2005\/Atom\/?$/.test(ns)) return;
      }
      const parentBase = parent?.base || base;
      const current = { name, tag, base: attrs["xml:base"] ? resolve(attrs["xml:base"], parentBase) : parentBase,
        namespaces: Object.create(parent?.namespaces || null) };
      if (!current.base) return;
      for (const key of Object.keys(attrs)) {
        if (key === "xmlns" || key.startsWith("xmlns:")) current.namespaces[key] = attrs[key];
      }
      const ns = current.namespaces[name.includes(":") ? "xmlns:" + name.split(":")[0] : "xmlns"];
      const media = /^https?:\/\/search\.yahoo\.com\/mrss\/?$/i.test(ns);
      const plain = !ns && !name.includes(":") || root === "feed" && /^https?:\/\/www\.w3\.org\/2005\/Atom\/?$/.test(ns);
      const entry = root === "rss" && tag === "item" && parent?.tag === "channel" && stack.length === 2 ||
        root !== "rss" && tag === "entry" && stack.length === 1;
      current.item = plain && entry || media && tag === "group" && parent?.item;
      let source;
      if (root === "asx" && plain && tag === "base" && attrs.href && (parent?.tag === "asx" || parent?.item)) {
        parent.base = resolve(attrs.href, current.base);
        if (!parent.base) return;
      } else if (parent?.item) {
        if (root !== "asx" && media && tag === "content" && (!attrs.medium || /^video$/i.test(attrs.medium))) source = attrs.url;
        else if (plain && root === "rss" && name === "enclosure") source = attrs.url;
        else if (plain && root === "feed" && tag === "link" && /^enclosure$/i.test(attrs.rel)) source = attrs.href;
        else if (plain && root === "feed" && tag === "content" && /^video\//i.test(attrs.type)) source = attrs.src;
        else if (plain && root === "asx" && name === "ref") source = attrs.href;
      }
      if (source && sources.length < 32 && !/^(?:audio|image|text)\//i.test(attrs.type || "")) {
        const src = resolve(source, current.base);
        if (src && src !== base) sources.push({ src, type: attrs.type });
      }
      if (!raw.trimEnd().endsWith("/")) stack.push(current);
    }
    if (stack.length || !root) return;
    readConfig({ sources }, base);
    return true;
  }

  function xmlSources(text, base) {
    if (typeof text !== "string" || text.length > JSON_LIMIT || /<!DOCTYPE|<!ENTITY|<(?:\w+:)?(?:Protection|ProtectionHeader|ContentProtection|DRM|pssh|Laurl)\b/i.test(text)) return;
    const xml = text.replace(/<!--[\s\S]*?-->/g, "").trimStart().replace(/^<\?xml[^>]*>/i, "").trimStart();
    const decode = decodeXml;
    if (/^<(?:\w+:)?(?:rss|feed|asx)\b/i.test(xml)) return feedSources(xml, base);
    const smil = /^<(?:\w+:)?smil\b/i.test(xml);
    if (!smil && !/^<(?:\w+:)?playlist\b[^>]*\bxmlns(?::\w+)?\s*=\s*["']https?:\/\/xspf\.org\/ns\/0\/["']/i.test(xml)) return;
    const links = [];
    if (smil) {
      const mediaBase = /<(?:\w+:)?(?:meta|base)\b[^>]{0,8192}?\s(?:base|href)\s*=\s*(?:"([^"]+)"|'([^']+)')/i.exec(xml);
      if (mediaBase) {
        base = resolve(decode(mediaBase[1] ?? mediaBase[2]), base);
        if (!base) return;
      }
      for (const tag of xml.matchAll(/<(?:\w+:)?(?:video|ref)\b([^>]{1,16384})>/ig)) {
        const attrs = Object.fromEntries(Array.from(tag[1].matchAll(/\s(src|type)\s*=\s*(?:"([^"]*)"|'([^']*)')/gi),
          m => [m[1].toLowerCase(), decode(m[2] ?? m[3])]));
        if (attrs.src && !/^audio\//i.test(attrs.type || "")) links.push(attrs);
        if (links.length >= SOURCE_LIMIT) break;
      }
    } else {
      const tracks = /<(?:\w+:)?trackList\b[^>]*>([\s\S]*?)<\/(?:\w+:)?trackList>/i.exec(xml)?.[1];
      if (!tracks) return;
      for (const track of tracks.matchAll(/<(?:\w+:)?track\b[^>]*>([\s\S]*?)<\/(?:\w+:)?track>/gi)) {
        const location = /<(?:\w+:)?location\b[^>]*>\s*(?:<!\[CDATA\[([\s\S]{1,8192}?)\]\]>|([^<]{1,8192}))\s*<\/(?:\w+:)?location>/i.exec(track[1]);
        if (location) links.push({ src: location[1] ?? decode(location[2].trim()) });
        if (links.length >= SOURCE_LIMIT) break;
      }
    }
    readConfig({ sources: links }, base);
    return true;
  }

  // A few player APIs use JSON inside JSON, or an anti-XSSI prefix.
  // Decode only data, never script, and never resolve a serialized object
  // (including its other fields) as a relative URL.
  const settingsPrefix = /^\s*(?:[{"\[]|\)\]\}',?|for\s*\(\s*;\s*;\s*\)\s*;|data:application\/json[;,])/i;
  function parseSettings(value) {
    if (typeof value !== "string" || value.length > JSON_LIMIT) return;
    try {
      let text = value.trimStart();
      const uri = /^data:application\/json(?:;charset=[\w-]+)?(;base64)?,/i.exec(text);
      if (uri) {
        const body = decodeURIComponent(text.slice(uri[0].length));
        text = uri[1] ? new TextDecoder("utf-8", { fatal: true }).decode(Uint8Array.from(atob(body), c => c.charCodeAt(0))) : body;
      }
      return JSON.parse(text.replace(/^(?:\)\]\}',?|for\s*\(\s*;\s*;\s*\)\s*;)\s*/, ""));
    } catch {}
  }

  // An oEmbed video may consist solely of a video element and sources.
  // Read the attributes as text. Never insert HTML, load frames or run code.
  function embeddedVideo(html, add) {
    if (typeof html !== "string" || html.length > 16384 ||
        !/^\s*<video\b[^<>]*>(?:\s*<source\b[^<>]*>)*\s*<\/video>\s*$/i.test(html) ||
        /\b(?:data-drm|data-license-url|data-encrypted)\b/i.test(html)) return;
    for (const [, raw] of html.matchAll(/<(?:video|source)\b([^<>]*)>/gi)) {
      const attrs = Object.fromEntries(Array.from(raw.matchAll(/\s([\w:-]+)\s*=\s*(?:"([^"]*)"|'([^']*)')/g),
        m => [m[1].toLowerCase(), decodeXml(m[2] ?? m[3])]));
      if (attrs.src && !/^\s*(?:data:|<|#)/i.test(attrs.src)) add(attrs.src, attrs.type);
    }
  }

  function configuration(data, base, output, paths) {
    const direct = /^(?:file|src|url|contentUrl|video_?url|hls_?url|dash_?url|playback_?url|manifest_?url|mp4|hls|dash|progressive|manifest)$/i;
    // A lesson, edge or other container can have unrelated links. Recurse
    // through it without granting a bare "url" the status of a video.
    const wrappers = /^(?:data|props|pageProps|config|request|playlist_?items?|results?|payload|courses?|lessons?|modules?|chapters?|lectures?|episodes?|items?|edges?|nodes?|attributes|viewer)$/i;
    const quality = /^(?:\d{2,4}p?(?:\d{2})?|[248]k|uhd|fhd|hd|sd|high|medium|low|original|auto)$/i;
    const groups = /^(?:(?:video|lesson|media)_?player|(?:video|playback)_?sources?|sources?_?by_?quality|(?:video|lesson|media)_?playback|video_?versions?|player|player_?config|media|videos?|sources?|playback|stream(?:s|ingData)?|formats|files|playlist|renditions|variants|hls|dash|progressive)$/i;
    // GraphQL fields can name the operation (getLesson, videoById).
    // A lesson wrapper still cannot nominate a bare URL as a video.
    const operation = /^(?:get|fetch|find|load|query)?_?(video|player|playback|lesson|lecture|module|course|episode|recording|chapter|clip|reel|asset)s?(?:_?by_?(?:id|uuid|slug|key))?$/i;
    let remaining = 192, decoding = JSON_LIMIT;
    function add(value, type, info) {
      if (typeof value !== "string" || !value.trim() || output.size >= SOURCE_LIMIT) return;
      if (/^\s*(?:#EXTM3U|data:|<)/i.test(value)) {
        const renditions = new Map();
        inlineMaster(value, base, renditions);
        for (const [url, data] of renditions) {
          if (output.size >= SOURCE_LIMIT) break;
          output.set(url, { ...info, ...data });
        }
        return;
      }
      if (value.length > 8192 || settingsPrefix.test(value) || /^\s*(?:%7b|%5b|%22|['<])/i.test(value) ||
          /[{}\r\n"]/.test(value)) return;
      let url;
      try { url = address(new URL(value, base).href); } catch { return; }
      if (!url || url === base) return;
      const label = typeof type === "string" ? type.split(";")[0].trim().toLowerCase() : "";
      const mime = ({ hls: "application/vnd.apple.mpegurl", dash: "application/dash+xml",
        mp4: "video/mp4", webm: "video/webm" })[label] || label;
      if (typeof mime !== "string") return;
      if (/^(?:audio|image|text)\//i.test(mime)) return;
      if (!/(?:\.(?:m3u8?|mpd|ismc|m4v|mp4|webm|mov|mkv|ogv|wmv|avi|flv|3gp|mpg|mpeg)|\.isml?\/manifest)\/?$/i.test(url.split("?")[0]) &&
          !/^(?:video\/(?:mp4|webm|ogg|quicktime)|application\/(?:dash\+xml|vnd\.ms-sstr\+xml|vnd\.apple\.mpegurl|x-mpegurl))$/.test(mime)) return;
      output.set(url, { ...info, url, mime: mime.slice(0, 96), time: Date.now() });
    }
    function visit(obj, depth, video, declared, inherited) {
      if (!obj || depth > 12 || remaining-- < 1 || output.size >= SOURCE_LIMIT) return;
      if (Array.isArray(obj)) {
        for (const child of obj.slice(0, 32)) visit(child, depth + 1, video, declared, inherited);
        return;
      }
      if (typeof obj === "string") {
        if (settingsPrefix.test(obj)) {
          if (obj.length > decoding) return;
          decoding -= obj.length;
          visit(parseSettings(obj), depth + 1, video, declared, inherited);
        } else if (video) add(obj, declared, inherited);
        return;
      }
      if (typeof obj !== "object" || obj.drm || obj.encrypted || obj.has_drm || obj.licenseUrl ||
          obj.license_url || obj.keySystems || obj.key_systems || obj.contentProtection) return;
      const type = obj.mimeType || obj.mime_type || obj.type || obj.mime;
      // Carry descriptive fields only down this video's own branch.
      const info = { ...inherited };
      const title = obj.title || obj.videoTitle || obj.video_title || (video && obj.name);
      if (typeof title === "string" && title.length <= 256 && !/https?:|[?&]\w+=/i.test(title)) info.title = title.slice(0, 120);
      const size = obj.height || obj.videoHeight || obj.resolution || obj.quality || obj.label;
      const height = Number(/^(?:\d{2,5}x)?(\d{2,5})p?$/i.exec(typeof size === "string" || typeof size === "number" ? size : "")?.[1]);
      if (height >= 64 && height <= 16384) info.height = height;
      const poster = obj.poster || obj.thumbnailUrl || obj.thumbnail_url || obj.thumbnail;
      if (typeof poster === "string" && poster.length <= 2048) {
        const picture = resolve(poster, base);
        if (picture) info.poster = picture;
      }
      const resource = obj.resource_type || obj.resourceType;
      if (typeof resource === "string" && resource.toLowerCase() === "video") add(obj.secure_url, type, info);
      if (obj.type === "video") embeddedVideo(obj.html, (value, type) => add(value, type, info));
      const event = obj.event || obj.type;
      const videoPayload = typeof event === "string" && event.length <= 64 && playerEvent.test(event);
      let checked = 0;
      for (const key in obj) {
        if (checked++ >= 48 || remaining <= 0) break;
        if (!Object.prototype.hasOwnProperty.call(obj, key)) continue;
        if (key.length > 64) continue;
        const value = obj[key];
        if (direct.test(key) && typeof value === "string" &&
            (video || !/^(?:src|file|url)$/i.test(key) || typeof type === "string" && /^(video|application)/i.test(type))) {
          visit(value, depth + 1, true, type || (/^(?:hls|dash|mp4)(?:_?url)?$/i.test(key) ? key.replace(/_?url$/i, "") : ""), info);
        } else if (value && (typeof value === "object" || typeof value === "string")) {
          const op = operation.exec(key);
          const group = groups.test(key) || video && quality.test(key) || videoPayload && /^(?:payload|data)$/i.test(key) ||
            op && /^(?:video|player|playback|clip|reel|recording)$/i.test(op[1]);
          if (group || op || wrappers.test(key)) {
            const namedHeight = video && /^(\d{2,4})p?$/i.exec(key);
            visit(value, depth + 1, group || video && /^(?:edges?|nodes?|items?|attributes|data)$/i.test(key),
              undefined, namedHeight ? { ...info, height: Number(namedHeight[1]) } : info);
          }
        }
      }
    }
    visit(data, 0, false);
    if (!paths || !data || data.drm || data.encrypted || data.has_drm || data.licenseUrl || data.keySystems) return;
    // A GraphQL patch can carry its path directly or refer to a pending
    // ID in an earlier part. Only traverse recognized player/lesson paths.
    const path = value => Array.isArray(value) && value.length <= 12 && value.every(key =>
      Number.isSafeInteger(key) && key >= 0 || typeof key === "string" && key.length <= 64 &&
      (wrappers.test(key) || groups.test(key) || operation.test(key))) ? value : null;
    for (const patch of Array.isArray(data.pending) ? data.pending.slice(0, 24) : []) {
      const prefix = path(patch?.path);
      if (prefix && typeof patch.id === "string" && patch.id.length <= 64) bounded(paths, patch.id, prefix, 24);
    }
    function apply(patch) {
      if (!patch || patch.drm || patch.encrypted || patch.has_drm || patch.licenseUrl || patch.keySystems) return;
      const prefix = patch.path == null ? paths.get(patch.id) : path(patch.path);
      const extra = patch.subPath == null ? [] : path(patch.subPath);
      if (!prefix || !extra || prefix.length + extra.length > 12) return;
      let video = false;
      for (const field of prefix.concat(extra)) {
        if (typeof field !== "string") continue;
        const op = operation.exec(field);
        video = groups.test(field) || !!op && /^(?:video|player|playback|clip|reel|recording)$/i.test(op[1]) ||
          video && /^(?:edges?|nodes?|items?|attributes|data)$/i.test(field);
      }
      visit(patch.data, 0, video);
      visit(patch.items, 0, video);
    }
    for (const patch of Array.isArray(data.incremental) ? data.incremental.slice(0, 24) : []) apply(patch);
    for (const entry of Array.isArray(data.completed) ? data.completed.slice(0, 24) : []) paths.delete(entry?.id);
  }

  const graphEndpoint = url => /(?:^|\/)(?:graphql|gql)(?:\/|$)/i.test(new URL(url).pathname);
  function readConfig(data, url, paths, revision) {
    pageStamp();
    if (revision && revision < revisions.get(url)) return;
    try {
      if (typeof data === "string") data = parseSettings(data);
      if (!data || typeof data !== "object" && typeof data !== "string") return;
      const output = new Map();
      configuration(data, url, output, paths || (graphEndpoint(url) ? new Map() : null));
      if (revision && output.size) bounded(revisions, url, revision, 32);
      for (const [key, value] of output) {
        // A numbered revision of the same named video replaces its
        // predecessor. Opaque tokens alone cannot identify a clip.
        if (key.includes("revision=")) {
          const link = new URL(key);
          if (/^\d+$/.test(link.searchParams.get("revision") || "") &&
              link.searchParams.size === 1 && /\.(?:mp4|m3u8|webm|mpd|mov)$/i.test(link.pathname)) {
            const prefix = link.origin + link.pathname + "?revision=";
            for (const old of sources.keys()) {
              if (old.startsWith(prefix) && /^\d+$/.test(old.slice(prefix.length))) sources.delete(old);
            }
          }
        }
        bounded(sources, key, value, SOURCE_LIMIT);
      }
    } catch {}
  }

  function configEndpoint(url) {
    const path = new URL(url).pathname;
    if (/\/(?:chat|inbox|messages?|notifications?|account|auth|profile)(?:\/|$)/i.test(path)) return false;
    return /(?:player|config|playback|video|stream|manifest|source|media|playlist|watch|episode|course|lecture|lesson|graphql|\/gql\b|\/resolve\/?$)/i.test(path) ||
      /\/(?:clips?|reels?|assets?|play|oembed)(?:\/|$)/i.test(path);
  }
  const streaming = mode => ["multipart", "events", "ndjson", "sequence"].includes(mode);
  // Parse one bounded record at a time, including GraphQL patches. Never
  // keep the original event, request body, credentials or event history.
  function streamConfig(mode, mime, url) {
    if (mode === "multipart") return multipart(mime, url);
    const paths = new Map(), page = pageStamp();
    let pending = "", data = [], event = "", count = 0, size = 0, lines = 0;
    let sequenceStarted = false, attempts = 0;
    function record(value) {
      if (!value.trim()) return true;
      if (++count > 24) return false;
      readConfig(value, url, paths);
      return count < 24;
    }
    return (text, done) => {
      size += text.length;
      if (size > JSON_LIMIT || pageStamp() !== page) return false;
      if (mode === "sequence") {
        // RFC 7464 permits pretty-printed objects. A trailing LF can
        // complete a record while a player keeps the connection open.
        const records = text.split("\x1e");
        if (sequenceStarted) pending += records[0];
        if (records.length > 8192) return false;
        for (let i = 1; i < records.length; i++) {
          if (sequenceStarted && !record(pending)) return false;
          sequenceStarted = true;
          pending = records[i];
        }
        if (done) return record(pending);
        if (pending.endsWith("\n") && /[}\]]$/.test(pending.trimEnd()) && ++attempts <= 48) {
          try {
            const parsed = JSON.parse(pending);
            pending = "";
            readConfig(parsed, url, paths);
            if (++count >= 24) return false;
          } catch {} // An inner object can end with LF before the outer one.
        }
        return true;
      }
      const records = (pending + text).split("\n");
      pending = done ? "" : records.pop();
      for (const raw of records) {
        if (++lines > 8192) return false;
        const line = raw.replace(/\r$/, "");
        if (mode !== "events") {
          if (!record(line)) return false;
        } else if (!line) {
          if (event === "complete") return false;
          if ((!event || /^(?:message|next|data|video|player|playback|manifest|sources)$/.test(event)) && !record(data.join("\n"))) return false;
          data = [];
          event = "";
        } else if (line.startsWith("data:")) data.push(line.slice(5).replace(/^ /, ""));
        else if (line.startsWith("event:")) event = line.slice(6).trim();
      }
      return true;
    };
  }

  const playerEvent = /^(?:(?:video|player|playback|media|stream)(?:[:._-]?(?:load|ready|start|update|config|sources?|manifest|url|playback|data))?|sources?|manifest|hls|dash|loadVideo)$/i;
  const mediaEnvelope = /"(?:video(?:Player|Sources?|_?url|_?versions)?|getLesson|lessonPlayback|player(?:Config)?|playback(?:Sources)?|sources?|manifest|stream(?:s|ingData)?|hls|dash|renditions|incremental|pending)"\s*:/i;

  // Only direct same-origin relatives may suggest sources by postMessage.
  // Do not forward the original event or stringify arbitrary object graphs.
  let messageStart = 0, messages = 0, messageBytes = 0;
  window.addEventListener?.("message", e => {
    try {
      if (!e.isTrusted || !e.source || e.source === window || e.origin !== location.origin ||
          (e.source !== window.parent && e.source.parent !== window)) return;
      const now = Date.now();
      if (now - messageStart > 10000) { messageStart = now; messages = messageBytes = 0; }
      if (messages >= 24) return;
      let data = e.data;
      if (typeof data === "string") {
        if (data.length > JSON_LIMIT || !settingsPrefix.test(data) || !mediaEnvelope.test(data) &&
            !/"(?:event|type)"\s*:\s*"(?:video|player|playback|media|stream|sources?|manifest|hls|dash|loadVideo)/i.test(data)) return;
        if ((messageBytes += data.length) > JSON_LIMIT) return;
        data = parseSettings(data);
      }
      if (!data || typeof data !== "object" || Array.isArray(data)) return;
      const name = data.event || data.type;
      const named = typeof name === "string" && name.length <= 64 && playerEvent.test(name);
      if (!named && (name && name !== "next" && name !== "data" ||
          !name && !["video", "player", "playerConfig", "videoPlayer", "playback", "sources", "manifest", "hls", "dash"]
            .some(k => Object.prototype.hasOwnProperty.call(data, k)))) return;
      const base = address(e.source.document?.baseURI || document.baseURI);
      if (!base || new URL(base).origin !== e.origin) return;
      messages++;
      readConfig(named ? { player: data } : data, base);
    } catch {} // The sender may have navigated since posting.
  });

  // Engine.IO message + Socket.IO text event. Ignore binary attachments,
  // other namespaces, acknowledgements, unrelated events and extra args.
  function socketEvent(data, base, paths) {
    const header = /^42(?:\/(?:video|player|playback|media|streams?)?,)?\d{0,10}(?=\[)/i.exec(data);
    if (!header) return;
    const payload = data.slice(header[0].length);
    const name = /^\[\s*"([a-z0-9:._-]{1,64})"\s*,/i.exec(payload)?.[1];
    if (!name || !playerEvent.test(name)) return;
    const packet = parseSettings(payload);
    if (!Array.isArray(packet) || packet.length !== 2 || packet[0] !== name) return;
    const value = packet[1];
    if (typeof value === "string" && !settingsPrefix.test(value) && !/^(?:sources?|manifest|hls|dash|playback|video(?:[:._-]?(?:url|sources?))?)$/i.test(name)) return;
    readConfig({ player: value }, base, paths);
  }

  // Observe only incoming text on a player channel opened by this page.
  // Never inspect sent data, headers, protocols, chat or binary messages.
  function watchChannel(name) {
    if (typeof window[name] !== "function") return;
    const socket = name === "WebSocket";
    window[name] = new Proxy(window[name], {
      construct(native, args, target) {
        const stream = Reflect.construct(native, args, target);
        try {
          if (eventStreams >= 4) return stream;
          const channel = new URL(stream.url);
          const socketIO = socket && /\/(?:socket\.io)(?:\/|$)/i.test(channel.pathname);
          if (socket) {
            if (!/^wss?:$/.test(channel.protocol) ||
                !socketIO && !/\/(?:graphql|gql|player|playback|video|streams?|lessons?|lectures?|clips?|reels?)(?:\/|$)/i.test(channel.pathname) ||
                /\/(?:chat|messages?|notifications?|inbox|auth|account|profile)(?:\/|$)/i.test(channel.pathname)) return stream;
            channel.protocol = channel.protocol === "wss:" ? "https:" : "http:";
            channel.search = "";
          }
          const url = address(channel.href);
          if (!url || !socketIO && !configEndpoint(url)) return stream;
          const page = pageStamp(), paths = new Map();
          const names = socket ? ["message"] : ["message", "next", "data", "video", "player", "playback", "manifest", "sources"];
          const end = socket ? "close" : "complete";
          let total = 0, count = 0, stopped = false;
          function stop() {
            if (stopped) return;
            stopped = true;
            eventStreams--;
            clearTimeout(timer);
            paths.clear();
            for (const name of names) stream.removeEventListener(name, read);
            stream.removeEventListener(end, stop);
            window.removeEventListener("pagehide", stop);
          }
          function read(e) {
            if (stopped || page !== pageStamp()) return stop();
            const data = e.data;
            if (typeof data !== "string") return;
            if ((total += data.length) > JSON_LIMIT) return stop();
            if (socket && data.startsWith("42")) socketEvent(data, url, paths);
            else if (!socket || !socketIO && /^\s*[\[{]/.test(data) && mediaEnvelope.test(data)) {
              readConfig(data, url, paths);
            }
            if (++count >= 24) stop();
          }
          const timer = setTimeout(stop, 10000);
          eventStreams++;
          observe(stream, "close", stop);
          for (const name of names) stream.addEventListener(name, read);
          stream.addEventListener(end, stop);
          window.addEventListener("pagehide", stop);
        } catch {}
        return stream;
      },
    });
  }
  for (const name of ["EventSource", "WebSocket"]) {
    try { watchChannel(name); } catch {}
  }

  // Keep one bounded, incomplete MIME part. Parse a JSON part as soon
  // as the next boundary arrives, even if the player keeps streaming.
  function multipart(mime, url) {
    const match = /(?:^|;)\s*boundary\s*=\s*(?:"([^"]{1,70})"|([^;\s]{1,70}))(?:\s*;|\s*$)/i.exec(mime);
    const name = match?.[1] || match?.[2];
    if (!name || !/^[a-z0-9'()+_,./:=?-]+$/i.test(name)) return;
    const marker = "--" + name;
    const paths = new Map(), page = pageStamp();
    let active = false, rest = "", lines = [], count = 0, size = 0;
    return (text, done) => {
      size += text.length;
      if (size > JSON_LIMIT || pageStamp() !== page) return false;
      const incoming = (rest + text).split("\n");
      rest = done ? "" : incoming.pop();
      for (let line of incoming) {
        if (line.endsWith("\r")) line = line.slice(0, -1);
        if (line !== marker && line !== marker + "--") {
          if (active) lines.push(line);
          if (lines.length > 8192) return false;
          continue;
        }
        if (active) {
          const blank = lines.indexOf("");
          if (blank > 0 && blank <= 24) {
            const headers = lines.slice(0, blank).join("\n");
            if (/^content-type:\s*application\/(?:graphql-response\+)?json(?:\s*;.*)?\s*$/im.test(headers) &&
                !/^content-disposition:/im.test(headers)) {
              readConfig(lines.slice(blank + 1).join("\n"), url, paths);
            }
          }
        }
        if (line !== marker || ++count > 24) return false;
        lines = [];
        active = true;
      }
      return true;
    };
  }

  window.addEventListener?.("klippo-read-config", () => {
    if (scope !== location.href) clear();
    let left = JSON_LIMIT, count = 0;
    const output = new Map();
    const selector = 'script[type="application/json" i], [data-player-config], ' +
      ':is(video, video > source, video-js, hls-video, dash-video, media-player, video-player):is([data-setup], [data-plyr-config], [data-sources], [data-config], [data-options], [data-source])';
    for (const node of document.querySelectorAll(selector)) {
      if (count++ >= 20 || left <= 0 || output.size >= SOURCE_LIMIT) break;
      if (node.mediaKeys || node.closest?.("[data-drm], [data-license-url], [data-encrypted]")) continue;
      const script = node.localName === "script";
      for (const key of script ? [""] : ["data-setup", "data-player-config", "data-plyr-config", "data-sources",
        "data-config", "data-options", "data-source"]) {
        const text = script ? node.textContent : node.getAttribute(key);
        if (!text || text.length > left || !settingsPrefix.test(text)) continue;
        left -= text.length;
        try {
          const value = parseSettings(text);
          configuration(script ? value : { player: value }, document.baseURI, output);
        } catch {}
      }
    }
    const inline = document.querySelectorAll('video[src^="data:" i], video > source[src^="data:" i], video[data-hls], video[data-dash], script[type="application/dash+xml" i], script[type="application/vnd.apple.mpegurl" i], script[type="application/x-mpegurl" i]');
    for (let i = 0; i < Math.min(inline.length, SOURCE_LIMIT); i++) {
      const node = inline[i];
      if (node.closest?.("[data-drm], [data-license-url], [data-encrypted]")) continue;
      const raw = node.localName === "script" ? node.textContent : node.getAttribute("data-hls") || node.getAttribute("data-dash") || node.getAttribute("src");
      if (raw && raw.length <= left) {
        left -= raw.length;
        inlineMaster(raw, document.baseURI, output);
      }
    }
    // Keep the order of renditions within a response. New links to the
    // same resource are more useful than its older signed variants.
    const recent = new Map();
    for (const [key, entry] of sources) {
      if (Date.now() - entry.time >= 120000) { sources.delete(key); continue; }
      const path = key.split("?")[0];
      if (!recent.has(path)) recent.set(path, []);
      recent.get(path).push(entry);
    }
    const fresh = new Map();
    for (const group of recent.values()) {
      for (const entry of group.reverse()) fresh.set(entry.url, { ...entry, recent: true });
    }
    for (const [key, entry] of output) if (!fresh.has(key)) fresh.set(key, entry);
    if (!fresh.size) return;
    const list = [];
    let room = 149990;
    for (const item of [...fresh.values()].slice(0, SOURCE_LIMIT)) {
      let row = JSON.stringify(item);
      if (row.length > room && item.poster) row = JSON.stringify({ ...item, poster: undefined });
      if (row.length > room) continue;
      room -= row.length + 1;
      list.push(row);
    }
    if (list.length) window.dispatchEvent(new CustomEvent("klippo-config-list", { detail: "[" + list.join(",") + "]" }));
  });

  const ranges = new Map();
  function rangeInfo(header, validator, contentLength) {
    const match = /^bytes (\d+)-(\d+)\/(\d+)$/i.exec(header || "");
    if (!match) return;
    const [start, end, size] = match.slice(1).map(Number);
    if (!Number.isSafeInteger(size) || start > end || end >= size ||
        contentLength && +contentLength !== end - start + 1) return;
    return { start, end, size, validator: validator || "" };
  }

  function inspectMode(url, mime, length, status, range) {
    if (!url || ![200, 206].includes(status) || status === 206 && !range) return "";
    const type = (mime || "").split(";")[0].trim().toLowerCase();
    const path = url.split("?")[0];
    if (/\.(?:ts|m4s|cmfv|cmfa|m4f|vtt|srt|ttml|key)$/i.test(path)) return "";
    if (status === 200 && !(Number(length) > JSON_LIMIT)) {
      if (type === "multipart/mixed" && graphEndpoint(url)) return "multipart";
      if (configEndpoint(url)) {
        if (/^application\/(?:[a-z0-9.-]+\+)?json$/.test(type)) return "json";
        if (/^(?:application|text)\/(?:x-)?(?:ndjson|jsonl|jsonlines)$/.test(type)) return "ndjson";
        if (type === "application/json-seq") return "sequence";
        if (type === "text/event-stream") return "events";
      }
    }
    if (/^(?:(?:application|binary)\/octet-stream|application\/(?:mp4|force-download))?$/.test(type) &&
        (!/\.[a-z0-9]{1,5}$/i.test(path) || /\.(?:bin|dat|php|asp|aspx|ashx|cgi|jsp|do|svc|m2ts|blob|raw|file|asset|media|data|srv)$/i.test(path)) &&
        !/[?&](?:mime|type|format)=(?:audio|video|hls|dash|m3u)/i.test(url)) {
      if (!range?.start) return "binary";
      const offset = ranges.get(url)?.offset;
      // Ignore arbitrary middle ranges. A player can ask for the index
      // before the beginning, or start its last request before the index.
      if (range.end + 1 === range.size || offset >= range.start && offset <= range.end) return "tail";
      return "";
    }
    return status === 200 && candidate(url, type, length) ? "playlist" : "";
  }

  function responseMode(url, mime, length, status, range, post) {
    const mode = inspectMode(url, mime, length, status, range);
    // Only parse mislabeled POST replies as JSON. The endpoint itself
    // cannot be offered as a stream or replayed.
    if (post && status === 200 && (mode === "playlist" || mode === "binary") && !(Number(length) > JSON_LIMIT) &&
        configEndpoint(url) && /^(?:text\/plain|(?:application|binary)\/octet-stream)?$/i.test((mime || "").split(";")[0].trim())) return "json";
    return mode;
  }

  // Only a compact signature crosses worlds. Never forward any binary data
  // and never treat an init fragment, a poster, or a key as a complete file.
  function videoSignature(request, url, mime) {
    window.dispatchEvent(new CustomEvent("klippo-video-signature", { detail: JSON.stringify({ request, url, mime }) }));
  }

  function boxAt(view, at, remaining) {
    if (at + 8 > view.byteLength) return;
    let length = view.getUint32(at), header = 8;
    if (length === 1) {
      if (at + 16 > view.byteLength) return;
      header = 16;
      length = view.getUint32(at + 8) * 4294967296 + view.getUint32(at + 12);
    } else if (!length) length = remaining;
    if (!Number.isSafeInteger(length) || length < header || remaining && length > remaining) return;
    return { length, header };
  }

  function videoIndex(text) {
    return /hdlr[\s\S]{8}vide/.test(text) && !/(?:encv|enca|pssh|mvex|schm[\s\S]{4}(?:cenc|cbcs))/.test(text);
  }

  // One forward-only MP4 validator for complete buffers and player
  // streams. Request only the next header or index, skipping all mdat
  // payloads. No separate network request or retained movie bytes.
  function* fragmentIndex(size) {
    const viewOf = b => new DataView(b.buffer, b.byteOffset, b.byteLength);
    const tag = (b, i) => String.fromCharCode(...b.subarray(i, i + 4));
    function children(b) {
      const items = [];
      for (let i = 0; i < b.length;) {
        const box = boxAt(viewOf(b), i, b.length - i);
        if (!box || items.length >= 512) return [];
        items.push({ type: tag(b, i + 4), data: b.subarray(i + box.header, i + box.length) });
        i += box.length;
      }
      return items;
    }
    const child = (boxes, kind) => boxes.find(b => b.type === kind)?.data;
    const word = (b, i) => b && i + 4 <= b.length ? viewOf(b).getUint32(i) : 0;
    const video = new Set();
    let brand = false, pending = false, videoFragments = 0, number = 0, indexed = false, budget = INDEX_LIMIT;
    const limit = size || Number.MAX_SAFE_INTEGER;
    for (let at = 0, count = 0; at < limit;) {
      if (++count > 8192 || budget < 16 || at + 8 > limit) return false;
      let header = yield { at, count: 8, boundary: true };
      // A chunked response ends cleanly only between complete boxes.
      if (!size && header === null) break;
      if (indexed) return false;
      if (word(header, 0) === 1) {
        if (at + 16 > limit) return false;
        const long = new Uint8Array(16);
        long.set(header);
        long.set(yield { at: at + 8, count: 8 }, 8);
        header = long;
      }
      const box = boxAt(viewOf(header), 0, limit - at);
      if (!box || !word(header, 0)) return false;
      const type = tag(header, 4);
      budget -= 16;
      const end = at + box.length;
      if (type === "mdat") {
        if (!pending || box.length <= box.header) return false;
        pending = false;
      } else if (type === "ftyp") {
        if (brand || number || box.length < box.header + 8) return false;
        const name = yield { at: at + box.header, count: 8 };
        if (/avif|heic|heix|mif1|avis|msdh|cmf[asv]/.test(tag(name, 0))) return false;
        brand = true;
      } else if (["moov", "moof", "mfra"].includes(type)) {
        if (!brand || pending || box.length > budget) return false;
        budget -= box.length;
        const data = yield { at: at + box.header, count: box.length - box.header };
        if (data.length !== box.length - box.header ||
            /encv|enca|pssh|senc|schm[\s\S]{4}(?:cenc|cbcs)/.test(new TextDecoder("latin1").decode(data))) return false;
        const boxes = children(data);
        if (type === "moov") {
          if (video.size || number) return false;
          const extendsBox = child(boxes, "mvex");
          if (!extendsBox) return false;
          const ids = new Set(children(extendsBox).filter(b => b.type === "trex").map(b => word(b.data, 4)));
          for (const track of boxes.filter(b => b.type === "trak")) {
            const fields = children(track.data);
            const tkhd = child(fields, "tkhd"), mdia = child(fields, "mdia");
            const id = word(tkhd, tkhd?.[0] === 1 ? 20 : 12);
            const handler = mdia && child(children(mdia), "hdlr");
            if (id && ids.has(id) && handler && tag(handler, 8) === "vide") video.add(id);
          }
          if (!video.size) return false;
        } else if (type === "moof") {
          if (!video.size || word(child(boxes, "mfhd"), 4) !== ++number) return false;
          let picture = false;
          for (const track of boxes.filter(b => b.type === "traf")) {
            const fields = children(track.data);
            const id = word(child(fields, "tfhd"), 4);
            if (!id) return false;
            if (fields.some(b => b.type === "trun" && word(b.data, 4))) {
              pending = true;
              if (video.has(id)) picture = true;
            }
          }
          if (!pending) return false;
          if (picture) videoFragments++;
        } else {
          if (size && end !== size || word(child(boxes, "mfro"), 4) !== box.length) return false;
          indexed = boxes.some(b => b.type === "tfra" && video.has(word(b.data, 4)) && word(b.data, 12) > 0);
          if (!indexed) return false;
        }
      } else if (!["free", "skip", "sidx", "pdin", "prft", "emsg"].includes(type)) return false;
      at = end;
    }
    return !pending && videoFragments > 0 && (indexed || videoFragments >= 2);
  }

  async function fragmentedMovie(read, size) {
    const start = Date.now(), parser = fragmentIndex(size);
    let step = parser.next();
    while (!step.done) {
      if (Date.now() - start > 2500) return false;
      step = parser.next(await read(step.value.at, step.value.count));
    }
    return step.value;
  }

  const streamInfo = new WeakMap(), activeIndexes = new Set();
  function streamIndex(info) {
    const size = Number(info?.length || 0);
    if (!info || info.page !== pageStamp() || info.range || !Number.isSafeInteger(size) || info.length && size <= HEAD || info.complete ||
        activeIndexes.size >= 4 || parentsOf(info.address) || parentsOf(info.url)) return;
    const page = pageStamp();
    let parser = fragmentIndex(size), step = parser.next(), offset = 0, buffer;
    const timer = setTimeout(stop, 30000);
    timer.unref?.();
    activeIndexes.add(stop);
    function stop() {
      clearTimeout(timer);
      activeIndexes.delete(stop);
      parser = step = buffer = null;
    }
    function push(value, done) {
      if (!parser) return;
      if (page !== pageStamp() || info.complete) return stop();
      if (done) {
        if (!size && !buffer && !step.done && step.value.boundary && step.value.at === offset) step = parser.next(null);
        const valid = offset > HEAD && (!size || offset === size) && step.done && step.value;
        stop();
        if (valid && parentsOf(info.address) === undefined && parentsOf(info.url) === undefined) {
          info.complete = true;
          videoSignature(info.url, info.address, "video/mp4");
        }
        return;
      }
      if (!ArrayBuffer.isView(value) || size && value.byteLength > size - offset) return stop();
      const bytes = new Uint8Array(value.buffer, value.byteOffset, value.byteLength);
      const end = offset + bytes.length;
      while (!step.done && step.value.at < end) {
        const { at, count } = step.value;
        if (!count || count > INDEX_LIMIT || size && at + count > size) return stop();
        // Never retain a subarray that pins the entire input chunk.
        buffer ||= new Uint8Array(count);
        const start = Math.max(offset, at);
        buffer.set(bytes.subarray(start - offset, Math.min(end, at + count) - offset), start - at);
        if (end < at + count) break;
        step = parser.next(buffer);
        buffer = null;
      }
      offset = end;
      if (step.done && !step.value) stop();
    }
    return { stop, read(value, done) { try { push(value, done); } catch { stop(); } } };
  }

  function movieStart(bytes) {
    // QuickTime files can omit ftyp. Other writers leave space for a
    // future header before the brand. Validate the actual boxes below.
    return ["ftyp", "moov", "mdat", "free", "skip", "wide", "uuid"].includes(String.fromCharCode(...bytes.subarray(4, 8)));
  }

  function legacyPrefix(bytes) {
    const tag = String.fromCharCode(...bytes.subarray(0, 4));
    return tag === "RIFF" && String.fromCharCode(...bytes.subarray(8, 12)) === "AVI " ||
      tag === "FLV\x01" || tag === "\0\0\x01\xba" || tag === "\x30\x26\xb2\x75" || bytes[0] === 0x47 || bytes[4] === 0x47;
  }

  // A Windows Media file uses an ASF header. Walk its declared objects
  // and require a clear video stream, the file length and matching data.
  function asfVideo(bytes, size) {
    if (bytes.length < 80 || !size) return false;
    const v = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    const guid = at => Array.from(bytes.subarray(at, at + 16), b => b.toString(16).padStart(2, "0")).join("");
    const length = at => v.getUint32(at, true) + v.getUint32(at + 4, true) * 4294967296;
    const end = length(16), count = v.getUint32(24, true);
    if (guid(0) !== "3026b2758e66cf11a6d900aa0062ce6c" || end + 50 > bytes.length ||
        end < 30 || count < 2 || count > 256 || bytes[28] !== 1 || bytes[29] !== 2) return false;
    let id, packets, video = false, at = 30;
    for (let n = 0; n < count; n++) {
      if (at + 24 > end) return false;
      const extent = length(at + 16);
      if (extent < 24 || at + extent > end) return false;
      const type = guid(at);
      if (type === "a1dcab8c47a9cf118ee400c00c205365") {
        if (extent < 104 || id || length(at + 40) !== size || v.getUint32(at + 88, true) & 1) return false;
        id = guid(at + 24);
        packets = length(at + 56);
      } else if (type === "9107dcb7b7a9cf118ee600c00c205365") {
        if (extent < 78 || v.getUint16(at + 72, true) & 0x8000) return false;
        if (guid(at + 24) === "c0ef19bc4d5bcf11a8fd00805f5c442b") {
          const fields = v.getUint32(at + 64, true);
          if (fields < 51 || 78 + fields > extent || !v.getUint32(at + 78, true) || !v.getUint32(at + 82, true)) return false;
          video = true;
        }
      } else if (!["b503bf5f2ea9cf118ee300c00c205365", "40a4d0d207e3d21197f000a0c95ea850",
          "4052d1861d31d011a3a400a0c90348f6", "3326b2758e66cf11a6d900aa0062ce6c",
          "74d40618dfca0945a4ba9aabcb96aae8"].includes(type)) return false;
      at += extent;
    }
    return at === end && video && packets > 0 && packets === length(end + 40) && id === guid(end + 24) &&
      guid(end) === "3626b2758e66cf11a6d900aa0062ce6c" && length(end + 16) > 50 && end + length(end + 16) <= size;
  }

  // A sync byte alone can be random data. Require a transport program
  // map declaring a video stream and a video PES on the declared PID.
  function transportVideo(bytes, size, stride) {
    if (!size || size % stride || bytes.length < stride * 8) return false;
    let map = -1, video = -1, seen = false;
    for (let i = stride - 188; i + 188 <= bytes.length; i += stride) {
      if (bytes[i] !== 0x47 || bytes[i + 1] & 0x80 || bytes[i + 3] & 0xc0) return false;
      const flags = (bytes[i + 3] >> 4) & 3;
      if (!flags) return false;
      if (!(bytes[i + 1] & 0x40) || flags === 2) continue;
      const pid = ((bytes[i + 1] & 31) << 8) | bytes[i + 2];
      let p = i + 4 + (flags === 3 ? bytes[i + 4] + 1 : 0);
      if (p + 4 >= i + 188) continue;
      if (pid === video && !bytes[p] && !bytes[p + 1] && bytes[p + 2] === 1 && (bytes[p + 3] & 0xf0) === 0xe0) seen = true;
      if (pid !== 0 && pid !== map) continue;
      p += 1 + bytes[p];
      if (p + 12 >= i + 188) continue;
      const end = p + 3 + ((bytes[p + 1] & 15) << 8 | bytes[p + 2]) - 4;
      if (end + 4 > i + 188) continue;
      if (pid === 0 && bytes[p] === 0) {
        for (let j = p + 8; j + 4 <= end; j += 4) {
          if (bytes[j] || bytes[j + 1]) { map = ((bytes[j + 2] & 31) << 8) | bytes[j + 3]; break; }
        }
      } else if (pid === map && bytes[p] === 2) {
        let j = p + 12 + ((bytes[p + 10] & 15) << 8 | bytes[p + 11]);
        while (j + 5 <= end) {
          if ([1, 2, 16, 27, 36, 51].includes(bytes[j])) video = ((bytes[j + 1] & 31) << 8) | bytes[j + 2];
          j += 5 + ((bytes[j + 3] & 15) << 8 | bytes[j + 4]);
        }
      }
    }
    return seen;
  }

  function legacySignature(bytes, size) {
    if (bytes.length < 32 || !legacyPrefix(bytes)) return "";
    const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    if (bytes[4] === 0x47 && transportVideo(bytes, size, 192)) return "video/vnd.dlna.mpeg-tts";
    if (bytes[0] === 0x47) return transportVideo(bytes, size, 188) ? "video/mp2t" : "";
    if (bytes[0] === 0x30) return asfVideo(bytes, size) ? "video/x-ms-wmv" : "";
    if (bytes[0] === 0x46) {
      if (!(bytes[4] & 1) || bytes[4] & ~5) return "";
      let p = view.getUint32(5);
      if (p < 9 || p + 4 > bytes.length || view.getUint32(p) !== 0) return "";
      p += 4;
      for (let n = 0; n < 128 && p + 16 <= bytes.length; n++) {
        const kind = bytes[p], length = view.getUint32(p) & 0xffffff;
        if (![8, 9, 18].includes(kind) || !length || size && p + 15 + length > size) return "";
        if (kind === 9 && length > 4 && [1, 2, 3, 4].includes(bytes[p + 11] >> 4) &&
            (bytes[p + 11] & 15) >= 1 && (bytes[p + 11] & 15) <= 7) return "video/x-flv";
        p += 15 + length;
      }
      return "";
    }
    const head = new TextDecoder("latin1").decode(bytes);
    if (head.startsWith("RIFF")) {
      const extent = view.getUint32(4, true) + 8;
      if (extent < 128 || size && extent > size || head.slice(12, 16) !== "LIST" || head.slice(20, 24) !== "hdrl") return "";
      const end = 20 + view.getUint32(16, true);
      if (end > extent || end > bytes.length) return "";
      const header = head.slice(24, end);
      return header.includes("avih") && /strh[\s\S]{4}vids/.test(header) && head.indexOf("movi", end) >= 0 ? "video/x-msvideo" : "";
    }
    return head.startsWith("\x00\x00\x01\xba") && /\x00\x00\x01[\xe0-\xef]/.test(head) && head.includes("\x00\x00\x01\xb3") ? "video/mpeg" : "";
  }

  function binarySignature(bytes, size, tail) {
    if (bytes.length < 12) return "";
    const mp4 = movieStart(bytes);
    const webm = bytes[0] === 26 && bytes[1] === 69 && bytes[2] === 223 && bytes[3] === 163;
    if (!mp4 && !webm) return legacySignature(bytes.subarray(0, HEAD), size);
    const head = new TextDecoder("latin1").decode(bytes);
    if (/(?:encv|enca|pssh|schm.{4}(?:cenc|cbcs))/.test(head)) return "";
    if (webm) return !head.split("\x1fC\u00b6u")[0].includes("\x50\x35") && /webm|matroska/.test(head) && /V_(?:VP[89]|AV1|MPEG)/.test(head) &&
      head.includes("\x1fC\u00b6u") ? (head.includes("matroska") ? "video/x-matroska" : "video/webm") : "";
    const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    let movie = false, payload = false;
    for (let i = 0, n = 0; i + 8 <= bytes.length && n++ < 32;) {
      // A zero-size final mdat extends to EOF, including when a
      // chunked response has no Content-Length. Require actual data.
      if (!size && movie && view.getUint32(i) === 0 && head.slice(i + 4, i + 8) === "mdat" && i + 8 < bytes.length) {
        return "video/mp4";
      }
      const box = boxAt(view, i, size ? size - i : 0);
      if (!box) return "";
      const type = head.slice(i + 4, i + 8);
      if (type === "moof" || type === "styp" || type === "pssh") return "";
      if (type === "ftyp") {
        if (box.length < box.header + 8 || i + box.header + 8 > bytes.length ||
            /(?:avif|heic|heix|mif1|avis|msdh|cmf[asv])/.test(head.slice(i + box.header, i + box.header + 8))) return "";
      }
      if (!payload && tail && ["ftyp", "moov", "free", "skip", "wide", "uuid"].includes(type) && i + box.length + 16 > bytes.length) {
        const next = Math.min(size || Infinity, i + box.length + 16);
        if (next <= INDEX_LIMIT && next > bytes.length) tail.more = next;
      }
      if (type === "moov") {
        const index = head.slice(i + box.header, i + box.length);
        if (tail && index.includes("mvex") && index.includes("vide")) tail.fragmented = true;
        movie = videoIndex(index);
      }
      if (type === "mdat" && box.length > box.header) {
        payload = true;
        const end = i + box.length;
        if (tail && !movie && end + 8 > bytes.length && end + 8 <= size) tail.offset = end;
      }
      i += box.length;
    }
    return movie && payload ? "video/mp4" : "";
  }

  function tailHasVideo(bytes, offset, size) {
    const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    const text = new TextDecoder("latin1").decode(bytes);
    for (let i = 0, n = 0; i + 8 <= bytes.length && n++ < 16;) {
      const box = boxAt(view, i, size - offset - i);
      if (!box) return false;
      const type = text.slice(i + 4, i + 8);
      if (type === "moov") return videoIndex(text.slice(i + box.header, i + box.length));
      if (!["free", "skip", "wide"].includes(type)) return false;
      i += box.length;
    }
    return false;
  }

  // Only combine ranges from the same document, signed URL, length and
  // validator. Keep an offset or one 64 KiB suffix per pending file.
  function joinRanges(request, url, range, bytes, offset) {
    if (scope !== location.href) clear();
    const now = Date.now();
    for (const [key, entry] of ranges) if (now - entry.time > 30000) ranges.delete(key);
    let entry = ranges.get(url);
    if (!entry || entry.size !== range.size || entry.validator !== range.validator) {
      entry = { time: now, size: range.size, validator: range.validator };
    }
    if (range.start === 0) {
      if (!offset) { ranges.delete(url); return; }
      entry.offset = offset;
    } else {
      const sample = bytes.subarray(0, HEAD);
      if (entry.offset && !(range.start <= entry.offset && entry.offset < range.start + sample.length)) return;
      // A player can consume a large final range before its header. The
      // cloned prefix and player-owned suffix can finish in either order.
      // Prefer an aligned index, then the suffix, while keeping one sample.
      if (!entry.offset && entry.bytes && entry.start !== range.start) {
        if (tailHasVideo(entry.bytes, entry.start, range.size)) return;
        if (entry.start + entry.bytes.length === entry.size && !tailHasVideo(sample, range.start, range.size)) return;
      }
      entry.start = range.start;
      entry.bytes = sample.slice();
    }
    if (entry.offset && entry.bytes && entry.start <= entry.offset &&
        tailHasVideo(entry.bytes.subarray(entry.offset - entry.start), entry.offset, range.size)) {
      ranges.delete(url);
      videoSignature(request, url, "video/mp4");
    } else bounded(ranges, url, entry, 8);
  }

  // Some players consume an entire buffer or Blob. Follow the declared
  // media box length without scanning the payload or requesting it again.
  async function inspectTail(request, url, value, range, declared) {
    const page = pageStamp();
    const size = value?.byteLength || value?.size;
    if (!Number.isSafeInteger(size) || size <= HEAD || reading >= 4) return;
    reading++;
    try {
      const read = async (at, count = HEAD) => value instanceof Blob ?
        new Uint8Array(await value.slice(at, at + count).arrayBuffer()) : ArrayBuffer.isView(value) ?
        new Uint8Array(value.buffer, value.byteOffset + at, Math.min(size - at, count)) :
        new Uint8Array(value, at, Math.min(size - at, count));
      if (range?.start) {
        const offset = ranges.get(url)?.offset;
        const at = offset >= range.start && offset <= range.end ? offset - range.start : size - HEAD;
        if (at > 0 && at < size) {
          const bytes = await read(at);
          if (page === pageStamp()) joinRanges(request, url, { ...range, start: range.start + at }, bytes);
        }
        return;
      }
      let tail = {};
      const total = range?.size || size;
      if (binarySignature(await read(0), total, tail)) return;
      // A leading box may hide the movie index or its fragmentation
      // marker from the first sample. Inspect only declared boundaries.
      for (let n = 0; n < 5 && tail.more && tail.more <= size; n++) {
        const sample = await read(0, tail.more);
        tail = {};
        if (page !== pageStamp()) return;
        if (binarySignature(sample, total, tail)) return videoSignature(request, url, "video/mp4");
      }
      if (tail.fragmented && !range) {
        if (declared && Number(declared) !== size) return;
        if (parentsOf(url) === undefined && parentsOf(request) === undefined && await fragmentedMovie(read, size) && page === pageStamp() &&
            parentsOf(url) === undefined && parentsOf(request) === undefined) videoSignature(request, url, "video/mp4");
        return;
      }
      if (!tail.offset || tail.offset + 8 > size) return;
      if (tailHasVideo(await read(tail.offset), tail.offset, total) && page === pageStamp()) videoSignature(request, url, "video/mp4");
    } finally { reading--; }
  }

  function examine(request, url, mode, value, length, range, revision) {
    const bytes = typeof value === "string" ? null : value instanceof Uint8Array ? value : new Uint8Array(value);
    if (mode === "tail") {
      if (bytes) joinRanges(request, url, range, bytes);
      return;
    }
    if (mode === "binary" && bytes) {
      const tail = {};
      const mime = binarySignature(bytes.subarray(0, INDEX_LIMIT), Number(length), tail);
      if (range) joinRanges(request, url, range, bytes, tail.offset);
      const fullFile = ["video/mp2t", "video/vnd.dlna.mpeg-tts", "video/x-ms-wmv"].includes(mime);
      if (mime && !(fullFile && (range || parentsOf(url) !== undefined || parentsOf(request) !== undefined))) {
        videoSignature(request, url, mime);
        return;
      }
    }
    const possibleJson = !range && (mode === "binary" || mode === "playlist") && configEndpoint(url) &&
      !(Number(length) > JSON_LIMIT) && settingsPrefix.test(bytes ? new TextDecoder().decode(bytes.subarray(0, 128)) : value);
    if (mode === "json" || possibleJson) {
      if (bytes && bytes.length > JSON_LIMIT || typeof value === "string" && value.length > JSON_LIMIT) return;
      readConfig(bytes ? new TextDecoder().decode(bytes) : value, url, null, revision);
    } else if (mode !== "binary" || !length || Number(length) <= LIMIT) {
      publish(request, url, value, revision);
    }
  }

  function candidate(url, mime, length) {
    if (!url || Number(length) > LIMIT) return false;
    const path = url.split("?")[0];
    if (/\.(?:m4s|cmfv|cmfa|m4f|ts|vtt|ttml|srt)$/i.test(path)) return false;
    const type = (mime || "").split(";")[0].trim().toLowerCase();
    if (/^(?:application|audio)\/(?:x-|vnd\.apple\.)?mpegurl$/.test(type) ||
        type === "application/dash+xml" || type === "video/vnd.mpeg.dash.mpd") return true;
    if (/^(?:application\/(?:rss\+xml|atom\+xml|x-ms-asx)|video\/x-ms-as[fx])$/.test(type) ||
        /\.(?:asx|rss|atom)$/i.test(path)) return true;
    if (/^video\/|^audio\//.test(type)) return /\.(?:m3u8?|mpd)$/i.test(path);
    if (/^(?:text\/(?:plain|xml)|application\/(?:xml|smil(?:\+xml)?|xspf\+xml|vnd\.ms-sstr\+xml))$/.test(type) || /\.(?:smil|smi|xspf)$/i.test(path)) return true;
    if (/^(?:application\/octet-stream|binary\/octet-stream)?$/.test(type)) {
      return !/\.(?:mp4|webm|mov|m4a|aac|mp3|ogg|png|jpe?g|gif|pdf|zip|json|js|css)$/i.test(path);
    }
    return false;
  }

  // A blocking reload and a normal reload can refer to one playlist.
  function fullPlaylist(url) {
    if (!/[?&]_HLS_(?:msn|part|skip)=/i.test(url)) return url;
    const at = url.indexOf("?");
    const directive = /^_HLS_(?:(?:msn|part)=\d+|skip=(?:yes|v2))$/i;
    const query = url.slice(at + 1).split("&").filter(pair => !directive.test(pair)).join("&");
    return url.slice(0, at) + (query ? "?" + query : "");
  }

  // Only relay the fields Klippo reads. Omit keys, licenses, subtitles,
  // segment query strings, unrelated XML elements, comments and titles.
  function compact(text, base) {
    const head = text.slice(0, 2048).trimStart();
    if (/^#EXTM3U(?:\s|$)/.test(head) && /^#EXT-X-(?:STREAM-INF|TARGETDURATION|MEDIA-SEQUENCE|PART-INF|ENDLIST|I-FRAME-STREAM-INF|IMAGE-STREAM-INF|I-FRAMES-ONLY|IMAGES-ONLY)\b/m.test(text)) {
      const lines = ["#EXTM3U"];
      const liveKey = fullPlaylist(base);
      const prior = liveMaps.get(liveKey);
      let variant = false, previousMap = "", previousPublicMap = "", usedMap = "", usedPublicMap = "";
      for (const raw of text.split(/\r?\n/)) {
        const line = raw.trim();
        if (!line) continue;
        if (!line.startsWith("#")) {
          if (!variant) {
            usedMap = previousMap;
            usedPublicMap = previousPublicMap;
          }
          lines.push(variant ? line : line.split(/[?#]/)[0]);
          variant = false;
        } else if (line.startsWith("#EXT-X-DEFINE:")) {
          lines.push(line);
        } else if (/^#EXT-X-(?:I-FRAME|IMAGE)-STREAM-INF:/.test(line)) {
          lines.push(line.split(":")[0] + ":");
        } else if (/^#EXT-X-STREAM-INF:/.test(line)) {
          variant = true;
          lines.push(line);
        } else if (/^#EXT-X-(?:SESSION-)?KEY:/.test(line)) {
          const method = /[:,]METHOD=([A-Z0-9-]+)/i.exec(line)?.[1];
          if (method !== "NONE" && !(method === "AES-128" && !/KEYFORMAT=(?!"identity")/i.test(line))) {
            lines.push(line.split(":")[0] + ":METHOD=SAMPLE-AES");
          }
        } else if (/^#EXT-X-MEDIA:/.test(line) && /[:,]\s*TYPE=(?:AUDIO|VIDEO)(?:,|$)/.test(line)) lines.push(line);
        else if (line.startsWith("#EXT-X-PART:")) {
          const duration = /[:,]\s*DURATION=([\d.]+)(?:,|$)/.exec(line)?.[1];
          if (!duration || !/[:,]\s*URI="[^"]+"/.test(line)) continue;
          usedMap = previousMap;
          usedPublicMap = previousPublicMap;
          // Only the presence of a part matters to the extension.
          lines.push("#EXT-X-PART:DURATION=" + duration);
        } else if (line.startsWith("#EXT-X-SKIP:")) {
          const skipped = /[:,]\s*SKIPPED-SEGMENTS=(\d+)/.exec(line)?.[1];
          if (skipped) lines.push("#EXT-X-SKIP:SKIPPED-SEGMENTS=" + skipped);
        }
        else if (/^#EXT-X-MAP:/.test(line)) {
          // Preserve a map change when only the private query differs.
          const redacted = line.replace(/(URI="[^"?#]*)[?#][^"]*/i, "$1");
          if (previousMap !== line && previousPublicMap === redacted) lines.push("#EXT-X-DISCONTINUITY");
          previousMap = line;
          previousPublicMap = redacted;
          lines.push(redacted);
        } else if (line === "#EXT-X-DISCONTINUITY") lines.push(line);
        else if (/^#EXTINF:/.test(line)) lines.push(line.split(",")[0] + ",");
        else if (/^#EXT-X-(?:ENDLIST|PLAYLIST-TYPE|TARGETDURATION|BYTERANGE|MEDIA-SEQUENCE|PART-INF|GAP|I-FRAMES-ONLY|IMAGES-ONLY)\b/.test(line)) lines.push(line);
        if (lines.length > 16000) return "";
      }
      // Keep private map queries in the page. Signal a changed header
      // even when the older section slid out before this reload.
      if (usedMap && usedMap.length <= 8192) {
        if (prior && prior.raw !== usedMap && prior.visible === usedPublicMap) lines.push("#KLIPPO-MAP-CHANGED");
        if (lines.includes("#EXT-X-ENDLIST")) liveMaps.delete(liveKey);
        else bounded(liveMaps, liveKey, { raw: usedMap, visible: usedPublicMap }, 32);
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
    if (/^<(?:\w+:)?SmoothStreamingMedia\b/.test(xml) && !/<!DOCTYPE|<!ENTITY/i.test(text)) {
      const out = [];
      for (const m of text.replace(/<!--[\s\S]*?-->/g, "").matchAll(/<(\/?)(?:\w+:)?(SmoothStreamingMedia|StreamIndex|QualityLevel|ProtectionHeader|Protection|ContentProtection|c)\b([^>]*)>/g)) {
        const [, close, tag, attrs] = m;
        if (tag === "c") {
          if (!close && out.at(-1) !== "<c/>") out.push("<c/>");
        } else if (/Protection/.test(tag)) {
          if (!close) out.push("<Protection/>");
        } else if (close) out.push("</" + tag + ">");
        else {
          const fields = attrs.match(/\s(?:Duration|TimeScale|IsLive|Type|Language|Bitrate|FourCC|MaxWidth|MaxHeight)\s*=\s*(?:"[\w.-]{0,64}"|'[\w.-]{0,64}')/g);
          out.push("<" + tag + (fields || []).join("") + (attrs.endsWith("/") ? "/>" : ">"));
        }
        if (out.length > 1024) return "";
      }
      return out.join("");
    }
    if (!/^<(?:\w+:)?MPD(?:\s|>)/.test(xml) || /<!DOCTYPE/i.test(text)) return "";
    const result = [];
    const clean = text.replace(/<!--[\s\S]*?-->/g, "");
    for (const match of clean.matchAll(/<(\/?)(?:\w+:)?(MPD|Period|AdaptationSet|Representation|Role|Viewpoint|Label|BaseURL|ContentProtection|SegmentTemplate|SegmentList|EssentialProperty|SupplementalProperty|ContentComponent)\b([^>]*)>/g)) {
      const [, end, name, attrs] = match;
      if (name === "EssentialProperty" || name === "SupplementalProperty") {
        // Forward the marker, never unrelated descriptor attributes.
        if (!end && /\sschemeIdUri\s*=\s*["']https?:\/\/dashif\.org\/guidelines\/(?:trickmode|thumbnail_tile)\/?["']/i.test(attrs)) {
          result.push('<EssentialProperty schemeIdUri="http://dashif.org/guidelines/trickmode"/>');
        } else if (!end && /\sschemeIdUri\s*=\s*["']urn:mpeg:mpegB:cicp:TransferCharacteristics["']/i.test(attrs)) {
          const value = /\svalue\s*=\s*["'](1|16|18)["']/.exec(attrs)?.[1];
          if (value) result.push('<SupplementalProperty schemeIdUri="urn:mpeg:mpegB:cicp:TransferCharacteristics" value="' + value + '"/>');
        }
      } else if (name === "BaseURL") {
        // The worker only needs to know that mirrors exist. Keep their
        // addresses and all template URLs inside the page.
        if (!end) result.push("<BaseURL/>");
      } else if (name === "Label") {
        if (!end && !attrs.endsWith("/")) {
          const start = match.index + match[0].length;
          const label = clean.slice(start, start + 513).split("<", 1)[0].trim();
          if (label && label.length <= 512) result.push("<Label>" + label + "</Label>");
        }
      } else if (end) result.push("</" + name + ">");
      else {
        const fields = attrs.match(/\s(?:type|start|duration|mediaPresentationDuration|contentType|mimeType|width|height|frameRate|bandwidth|codecs|lang|value|endNumber|audioSamplingRate)\s*=\s*(?:"[^"]*"|'[^']*')/g);
        result.push("<" + name + (name === "ContentProtection" ? "" : (fields || []).join("")) + (attrs.endsWith("/") ? "/>" : ">"));
      }
      if (result.length > 4000) return "";
    }
    return result.join("");
  }

  // Correlate the bytes a player consumed with requests already visible
  // to the browser. Weak keys keep neither the buffers nor the player alive.
  const mediaOwners = new WeakMap();
  // Several playlists can contain the same intro, ad or variant. Remember
  // contention even if a playlist reloads. Never let load order decide.
  const definitions = new Map();
  const templates = new Map();
  function parentsOf(url) {
    return openings.has(url) ? openings.get(url) : playlists.get(url);
  }

  function link(url, base, opening = false) {
    if (!url || url === base) return;
    const previous = parentsOf(url);
    if (previous === null || previous?.has(base)) return;
    const parents = previous || new Set();
    parents.add(base);
    const keep = opening || openings.has(url);
    if (keep) playlists.delete(url);
    bounded(keep ? openings : playlists, url, parents.size > 4 ? null : parents, keep ? 384 : 768);
  }

  function observedSource(request, url) {
    if (request === url) return url;
    // An opaque redirect target is often unrelated to the address in
    // the manifest. Bind only the request that actually returned it.
    const parents = owners(request);
    return parents === null || parents.size ? request : url;
  }

  function resolve(value, base) {
    if (!value || value.length > 8192) return "";
    try { return address(new URL(value, base).href); } catch { return ""; }
  }

  function linkSegments(text, base, request) {
    if (/<(?:\w+:)?SmoothStreamingMedia\b/.test(text.slice(0, 2048))) {
      if (/<(?:\w+:)?(?:Protection|ProtectionHeader|ContentProtection)\b|<!DOCTYPE/i.test(text)) return;
      const patterns = [];
      for (const m of text.matchAll(/<(?:\w+:)?StreamIndex\b([^>]*)>([\s\S]*?)<\/(?:\w+:)?StreamIndex>/g)) {
        if (!/\sType\s*=\s*["']video["']/i.test(m[1])) continue;
        const path = /\sUrl\s*=\s*["']([^"']{1,4096})["']/i.exec(m[1])?.[1];
        if (!path || path.includes("__klippo_num__")) continue;
        for (const q of m[2].matchAll(/<(?:\w+:)?QualityLevel\b[^>]*\sBitrate\s*=\s*["'](\d{1,10})["']/g)) {
          const url = resolve(path.replace(/&amp;/g, "&").replace(/\{bitrate\}/ig, q[1])
            .replace(/\{start[ _]?time\}/ig, "__klippo_num__"), base);
          const parts = url.split("__klippo_num__");
          if (parts.length === 2 && patterns.length < 96) patterns.push(parts);
        }
      }
      bounded(templates, base, patterns, 12);
      return;
    }
    if (!text.startsWith("#EXTM3U")) return linkDash(text, base);
    base = fullPlaylist(base);
    request = fullPlaylist(request);
    const master = text.includes("#EXT-X-STREAM-INF:");
    let variant = false, budget = 2 * LIMIT, sequence = 0;
    const vars = new Map();
    const parents = parentsOf(request) ?? parentsOf(base);
    if (base !== request && parentsOf(request) !== undefined) link(base, request, true);
    const parent = parents?.size === 1 && definitions.get(parents.values().next().value);
    function expand(line) {
      let length = line.length;
      const result = line.replace(/\{\$([A-Za-z0-9_-]+)\}/g, (_, key) => {
        const value = vars.get(key);
        if (value == null || (length += value.length) > 16384) throw Error();
        return value;
      });
      if (result.includes("{$") || (budget -= result.length) < 0) throw Error();
      return result;
    }
    for (const raw of text.split(/\r?\n/)) {
      const line = raw.trim();
      if (!line) continue;
      if (line.startsWith("#EXT-X-DEFINE:") && vars.size < 128 && line.length <= 16384) {
        try {
          const attrs = new Map(Array.from(line.slice(14).matchAll(/(?:^|,)\s*(NAME|VALUE|IMPORT|QUERYPARAM)="([^"]*)"/g), m => [m[1], m[2]]));
          const query = attrs.get("QUERYPARAM"), imported = attrs.get("IMPORT");
          const name = attrs.get("NAME") || query || imported;
          if (!name || !/^[\w-]{1,256}$/.test(name) || vars.has(name)) continue;
          let value;
          if (query) {
            const pair = new URL(base).search.slice(1).split("&").find(p => p.includes("=") && decodeURIComponent(p.split("=")[0]) === query);
            if (pair) value = decodeURIComponent(pair.slice(pair.indexOf("=") + 1));
          } else value = imported ? parent?.get(imported) : expand(attrs.get("VALUE"));
          if (typeof value === "string" && value.length <= 8192 && !/["\x00-\x1f]/.test(value)) vars.set(name, value);
        } catch {}
      } else if (line.startsWith("#")) {
        if (line.startsWith("#EXT-X-STREAM-INF:")) variant = true;
        if (line.startsWith("#EXT-X-PART:") || line.startsWith("#EXT-X-MEDIA:") && /[:,]\s*TYPE=VIDEO(?:,|$)/.test(line)) {
          const uri = /[:,]\s*URI="([^"]+)"/.exec(line)?.[1];
          if (uri && uri.length <= 8192) {
            try { link(resolve(expand(uri), base), base, master || sequence++ < 12); } catch {}
          }
        }
      } else {
        if ((!master || variant) && line.length <= 8192) {
          try { link(resolve(expand(line), base), base, master || sequence++ < 12); } catch {}
        }
        variant = false;
      }
      if (budget < 0) break;
    }
    if (master) bounded(definitions, base, vars, 16);
  }

  // Match observed DASH video fragments to their MPD, without fetching
  // anything. Only an exact URL or a bounded numeric substitution qualifies.
  function linkDash(text, base) {
    if (!/<(?:\w+:)?MPD\b/.test(text) || /<(?:\w+:)?ContentProtection\b|<!DOCTYPE/i.test(text)) return;
    const patterns = [], stack = [], pending = [];
    let entries = 0;
    const xml = s => s.replace(/&amp;/g, "&").replace(/&quot;/g, '"').replace(/&apos;/g, "'");
    const bases = node => node?.bases ?? node?.inherited ?? [base];
    function register(value, node, location) {
      if (!value || value.length > 8192 || !location ||
          (node.id?.length || 0) > 256 || (node.bandwidth?.length || 0) > 32 ||
          value.includes("__klippo_num__") || value.split("$", 19).length > 17) return;
      const url = resolve(value.replace(/\$(RepresentationID|Bandwidth|Number|Time)(?:%0(\d{1,2})d)?\$/g, (all, key, width) => {
        if (key === "Number" || key === "Time") return "__klippo_num__";
        const field = key === "RepresentationID" ? node.id : node.bandwidth;
        return field ? field.padStart(Number(width) || 0, "0") : all;
      }), location);
      if (!url || /\$[\w%]+\$/.test(url)) return;
      const parts = url.split("__klippo_num__");
      // Descriptors may appear after the affected representation.
      // Defer linking until the containing adaptation set is complete.
      if (parts.length <= 2 && pending.length < 8000) pending.push({ parts, node });
    }
    // Track inherited BaseURL and SegmentTemplate declarations per scope.
    // Ignore unsupported XML and audio rather than matching a loose suffix.
    let count = 0;
    const source = text.replace(/<!--[\s\S]*?-->/g, "");
    for (const m of source.matchAll(/<(\/?)(?:\w+:)?(MPD|Period|AdaptationSet|Representation|BaseURL|SegmentTemplate|SegmentURL|SegmentBase|EssentialProperty|SupplementalProperty|ContentComponent)\b([^>]*)>([^<]*)/g)) {
      if (++count > 8000 || stack.length > 20) return;
      const [, closing, tag, raw, body] = m;
      if (closing) {
        if (stack.at(-1)?.tag === tag) stack.pop().finish();
        continue;
      }
      if (raw.length > 16384) continue;
      const attrs = Object.fromEntries(Array.from(raw.matchAll(/\s(\w+)\s*=\s*(?:"([^"]*)"|'([^']*)')/g), a => [a[1], xml(a[2] ?? a[3])]));
      const parent = stack.at(-1);
      if (tag === "EssentialProperty" || tag === "SupplementalProperty") {
        if (parent && /^https?:\/\/dashif\.org\/guidelines\/(?:trickmode|thumbnail_tile)\/?$/i.test(attrs.schemeIdUri || "")) parent.ignore = true;
      } else if (tag === "ContentComponent") {
        if (parent && /^(audio|image|text)$/i.test(attrs.contentType || "")) parent.ignore = true;
      } else if (tag === "BaseURL") {
        if (!parent || !body.trim()) continue;
        parent.bases ||= [];
        for (const source of parent.inherited) {
          if (parent.bases.length >= 8) break;
          const url = resolve(xml(body.trim()), source);
          if (url && !parent.bases.includes(url)) parent.bases.push(url);
        }
      } else if (tag === "SegmentTemplate") {
        if (parent && attrs.media) parent.template = attrs.media;
      } else if (tag === "SegmentURL") {
        if (parent) for (const location of bases(parent)) register(attrs.media, parent, location);
      } else if (tag === "SegmentBase") {
        if (parent) parent.single = true;
      } else {
        const node = { tag, inherited: bases(parent), template: parent?.template, id: attrs.id,
          bandwidth: attrs.bandwidth, single: parent?.single,
          parent, ignore: /^(audio|text|image)(?:\/|$)/i.test(attrs.contentType || attrs.mimeType || "") ||
            !attrs.height && !attrs.codecs?.includes(",") &&
              (/^(?:mp4a|ac-3|ec-3|ac-4|opus|vorbis|flac|alac)(?:\.|$)/i.test(attrs.codecs || "") || !attrs.codecs && +attrs.audioSamplingRate > 0),
          finish() {
            if (tag !== "Representation") return;
            for (const location of bases(this)) {
              if (this.template) register(this.template, this, location);
              else if (this.single || /\.(?:mp4|webm)(?:\?|$)/i.test(location)) register(location, this, location);
            }
          } };
        if (raw.endsWith("/")) node.finish();
        else stack.push(node);
      }
    }
    for (const { parts, node } of pending) {
      let owner = node;
      while (owner && !owner.ignore) owner = owner.parent;
      if (owner) continue;
      if (parts.length === 1) link(parts[0], base, entries++ < 12);
      else if (patterns.length < 96) patterns.push(parts);
    }
    bounded(templates, base, patterns, 12);
  }

  function owners(url) {
    const parents = parentsOf(url);
    if (parents === null) return null;
    const found = new Set(parents);
    for (const [base, patterns] of templates) {
      if (patterns.some(([prefix, suffix]) => url.startsWith(prefix) && url.endsWith(suffix) &&
          /^\d{1,20}$/.test(url.slice(prefix.length, url.length - suffix.length)))) found.add(base);
    }
    return found;
  }

  function ownerOf(entry) {
    let url = entry?.source;
    for (let i = 0; url && i < 4; i++) {
      const parents = owners(url);
      if (!parents || parents.size > 1) return null;
      if (!parents.size) break;
      url = parents.values().next().value;
    }
    return url;
  }

  function matchVideo(video) {
    if (!video || video.localName !== "video" || video.mediaKeys) return;
    const entry = objects.get(video.currentSrc || video.src);
    let url = ownerOf(entry);
    const ambiguous = url === null;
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
      const detail = JSON.stringify({ url: url && address(url), kind: entry?.kind, ambiguous: ambiguous && !url });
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
            if (blobReads < 4 && value.size <= JSON_LIMIT && /^(?:(?:application|audio)\/(?:x-|vnd\.apple\.)?mpegurl|application\/dash\+xml)\b/i.test(value.type)) {
              const page = pageStamp(), base = document.baseURI;
              const result = value.text();
              blobReads++;
              result.then(body => {
                if (page === pageStamp()) readConfig({ hls: body }, base);
              }).catch(() => {}).finally(() => { blobReads--; });
            }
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
  // Observe only a player's own GET Response and derived objects. Never
  // consume the stream, wrap the native promise, or patch a reader prototype.
  function observe(target, name, after) {
    const native = target?.[name];
    if (typeof native !== "function") return;
    try {
      Object.defineProperty(target, name, { configurable: true, writable: true, value: function () {
        const result = Reflect.apply(native, this, arguments);
        try { if (this === target) after(result); } catch {}
        return result;
      } });
    } catch {} // Non-extensible response or reader.
  }

  function rememberBytes(value, source) {
    if (!value || typeof value !== "object") return;
    origins.set(value, source);
    if (ArrayBuffer.isView(value)) {
      if (value.byteOffset === 0 && value.byteLength === value.buffer.byteLength) origins.set(value.buffer, source);
      if (copying) trackSet(value);
    }
    if (value.byteLength) bounded(recentLengths, value.byteLength, Date.now(), 64);
    if (watched.has(value)) return;
    watched.add(value);
    // Follow explicit, single-input views and copies. Never guess from
    // matching lengths, timing, or the bytes of an unrelated buffer.
    for (const method of ["slice", "subarray", "transfer", "transferToFixedLength"]) {
      observe(value, method, copy => {
        const current = originOf(value);
        if (current) rememberBytes(copy, current);
      });
    }
    if (typeof Blob !== "undefined" && value instanceof Blob) {
      observe(value, "stream", stream => watchBody(stream, source));
      for (const method of ["arrayBuffer", "bytes"]) {
        observe(value, method, promise => promise.then(bytes => rememberBytes(bytes, source)).catch(() => {}));
      }
    }
  }

  function watchBody(body, source, binary) {
    if (!body || watched.has(body)) return;
    if (binary) streamInfo.set(body, binary);
    let inspect;
    function consume(value, done = false) {
      if (binary && inspect === undefined) inspect = streamIndex(binary) || null;
      inspect?.read(value, done);
      if (!done) rememberBytes(value, source);
    }
    watched.add(body);
    origins.set(body, source);
    function cancelIndex() {
      inspect?.stop();
      inspect = null;
    }
    function watchReader(reader, method) {
      if (!reader || watched.has(reader)) return;
      watched.add(reader);
      if (binary) observe(reader, method === "read" ? "cancel" : "return", cancelIndex);
      observe(reader, method, promise => promise.then(({ done, value }) => consume(value, done)).catch(cancelIndex));
    }
    // Native pipeTo bypasses getReader. Insert one backpressured identity
    // transform on a known body, preserving the destination options.
    try {
      const pipe = body.pipeTo, through = body.pipeThrough;
      if (typeof pipe === "function" && typeof through === "function" &&
          typeof TransformStream === "function" && typeof WritableStream === "function") {
        Object.defineProperty(body, "pipeTo", { configurable: true, writable: true, value: function (destination, options) {
          // Leave unfamiliar option bags and source-retaining pipes
          // entirely native. A cancellation must not drain their input.
          let supported = options == null;
          if (!supported && typeof options === "object") {
            try {
              const proto = Object.getPrototypeOf(options);
              const descriptors = Object.getOwnPropertyDescriptors(options);
              const signal = descriptors.signal?.value;
              supported = (proto === null || Object.getPrototypeOf(proto) === null) &&
                ["signal", "preventCancel", "preventClose", "preventAbort"].every(k =>
                  !(k in options) || descriptors[k] && "value" in descriptors[k]) &&
                !descriptors.preventCancel?.value &&
                (signal === undefined || typeof AbortSignal === "function" && signal instanceof AbortSignal && !signal.aborted);
            } catch {}
          }
          if (this !== body || !supported || !(destination instanceof WritableStream) || body.locked || destination.locked) {
            return Reflect.apply(pipe, this, arguments);
          }
          const tap = new TransformStream({ transform(value, controller) {
            try { consume(value); } catch {}
            controller.enqueue(value);
          }, flush() { try { consume(null, true); } catch {} } });
          const readable = Reflect.apply(through, body, [tap]);
          return Reflect.apply(pipe, readable, [destination, options]);
        } });
      }
    } catch {}
    observe(body, "getReader", reader => watchReader(reader, "read"));
    observe(body, "pipeThrough", stream => watchBody(stream, source, binary));
    observe(body, "tee", streams => { for (const stream of streams) watchBody(stream, source, binary); });
    for (const name of ["values", Symbol.asyncIterator]) observe(body, name, iterator => watchReader(iterator, "next"));
  }

  function watchResponse(response, source, binary) {
    if (watched.has(response)) return;
    watched.add(response);
    watchBody(response.body, source, binary);
    observe(response, "clone", copy => {
      // Cloning splits the original body and can replace the stream.
      watchBody(response.body, source, binary);
      watchResponse(copy, source, binary);
    });
    for (const method of ["blob", "arrayBuffer", "bytes"]) {
      observe(response, method, promise => promise.then(value => {
        rememberBytes(value, source);
        if (binary && binary.page === pageStamp()) return inspectTail(binary.url, binary.address, value, binary.range, binary.length);
      }).catch(() => {}));
    }
  }
  function originOf(value) {
    if (ArrayBuffer.isView(value) && origins.has(value.buffer)) return origins.get(value.buffer);
    return origins.get(value);
  }

  // Walk only named data properties of small player envelopes. Do not
  // enumerate user objects, invoke getters, or retain buffers/messages.
  function bytePaths(value) {
    const paths = [];
    let budget = 24;
    function visit(item, path) {
      if (!item || typeof item !== "object" || --budget < 0) return;
      const source = originOf(item);
      if (source) {
        paths.push({ path, source });
        return;
      }
      if (path.length >= 4 || ArrayBuffer.isView(item)) return;
      const keys = Array.isArray(item) ? [0, 1, 2, 3] : ["data", "bytes", "chunk", "buffer", "payload", "segment", "value"];
      for (const key of keys) {
        const child = Object.getOwnPropertyDescriptor(item, key)?.value;
        if (child && typeof child === "object" && budget > 0) visit(child, path.concat(key));
      }
    }
    visit(value, []);
    return paths;
  }

  function applyPaths(value, paths) {
    for (const { path, source } of paths) {
      let item = value;
      for (const key of path) item = item && Object.getOwnPropertyDescriptor(item, key)?.value;
      if (item && (ArrayBuffer.isView(item) || Object.prototype.toString.call(item) === "[object ArrayBuffer]" ||
          typeof Blob !== "undefined" && item instanceof Blob)) rememberBytes(item, source);
    }
  }

  // A channel created here has two known endpoints. Count successful
  // sends in each direction, including unrelated messages, to pair only
  // the corresponding delivery. Worker and iframe traffic is separate.
  const channels = new Set();
  function trackChannel(a, b) {
    let timer, stopped = false, active = Date.now();
    const cleanups = [];
    function stop() {
      if (stopped) return;
      stopped = true;
      clearTimeout(timer);
      channels.delete(stop);
      for (const cleanup of cleanups) cleanup();
    }
    function expire() {
      const left = active + 30000 - Date.now();
      if (left > 0) timer = setTimeout(expire, left);
      else stop();
    }
    function linkPorts(send, receive) {
      const pending = new Map(), post = send.postMessage;
      let sent = 0, received = 0;
      function deliver(event) {
        if (!event.isTrusted) return;
        const paths = pending.get(++received);
        pending.delete(received);
        if (paths && event.type === "message") {
          try { applyPaths(event.data, paths); } catch {}
        }
      }
      function postMessage(value) {
        const result = Reflect.apply(post, this, arguments);
        if (this === send && !stopped) {
          const number = ++sent;
          try {
            if (value && typeof value === "object") {
              const paths = bytePaths(value);
              if (paths.length) {
                active = Date.now();
                bounded(pending, number, paths, 32);
              }
            }
          } catch {}
        }
        return result;
      }
      cleanups.push(() => {
        pending.clear();
        receive.removeEventListener("message", deliver, true);
        receive.removeEventListener("messageerror", deliver, true);
        receive.removeEventListener("close", stop);
        try { if (send.postMessage === postMessage) delete send.postMessage; } catch {}
      });
      // On a MessagePort even capture callbacks run in registration
      // order. Install before the player's first handler can use a buffer.
      receive.addEventListener("message", deliver, true);
      receive.addEventListener("messageerror", deliver, true);
      receive.addEventListener("close", stop);
      Object.defineProperty(send, "postMessage", { configurable: true, writable: true, value: postMessage });
    }
    // Avoid keeping idle ports alive. Only actual media extends the lease.
    if (channels.size >= 24) channels.values().next().value();
    channels.add(stop);
    try {
      linkPorts(a, b);
      linkPorts(b, a);
      expire();
    } catch { stop(); }
  }

  // Track explicit full-width copies only after a page actually creates
  // a video SourceBuffer. Never patch shared typed-array prototypes.
  const recentLengths = new Map();
  let copying = false;
  function trackCopies() {
    if (copying) return;
    copying = true;
    try {
      if (typeof window.MessageChannel === "function") {
        window.MessageChannel = new Proxy(window.MessageChannel, {
          construct(native, args, target) {
            const result = Reflect.construct(native, args, target);
            try {
              trackChannel(result.port1, result.port2);
            } catch {}
            return result;
          },
        });
      }
    } catch {}
    try {
      if (typeof window.Uint8Array === "function") {
        window.Uint8Array = new Proxy(window.Uint8Array, {
          construct(native, args, target) {
            const result = Reflect.construct(native, args, target);
            try {
              const input = args[0];
              const source = input && typeof input === "object" && originOf(input);
              if (source && (input === result.buffer || ArrayBuffer.isView(input) &&
                  input.BYTES_PER_ELEMENT === 1 && input.byteLength === result.byteLength)) {
                rememberBytes(result, source);
              } else if (typeof input === "number" && Date.now() - recentLengths.get(input) < 30000) {
                // Length only limits observation. It never proves ownership.
                trackSet(result);
              }
            } catch {}
            return result;
          },
        });
      }
    } catch {}
  }

  const setters = new WeakSet();
  function trackSet(view) {
    if (!ArrayBuffer.isView(view) || view.BYTES_PER_ELEMENT !== 1 || setters.has(view)) return;
    setters.add(view);
    const write = view.set;
    Object.defineProperty(view, "set", { configurable: true, writable: true, value: function set(input, offset) {
      const result = Reflect.apply(write, this, arguments);
      if (this === view) {
        try {
          const source = originOf(input);
          if (source && ArrayBuffer.isView(input) && input.BYTES_PER_ELEMENT === 1 && (offset === undefined || offset === 0) &&
              input.byteLength === view.byteLength && !view.byteOffset && view.buffer.byteLength === view.byteLength) {
            rememberBytes(view, source);
          } else if (!source || source !== originOf(view)) {
            origins.delete(view);
            origins.set(view.buffer, null);
          }
        } catch {}
      }
      return result;
    } });
  }

  for (const name of ["Blob", "File"]) try {
    if (typeof window[name] === "function") {
      window[name] = new Proxy(window[name], {
        construct(native, args, target) {
          const blob = Reflect.construct(native, args, target);
          try {
            const parts = args[0];
            if (!Array.isArray(parts) || !parts.length || parts.length > 64 || !blob.size) return blob;
            let source, total = 0;
            for (let i = 0; i < parts.length; i++) {
              const part = Object.getOwnPropertyDescriptor(parts, i)?.value;
              const current = originOf(part);
              if (!current || source && current !== source) return blob;
              source = current;
              total += part.byteLength ?? part.size;
            }
            if (source && total === blob.size) rememberBytes(blob, source);
          } catch {}
          return blob;
        },
      });
    }
  } catch {}
  try {
    if (typeof window.structuredClone === "function") {
      window.structuredClone = new Proxy(window.structuredClone, {
        apply(native, receiver, args) {
          const result = Reflect.apply(native, receiver, args);
          try { applyPaths(result, bytePaths(args[0])); } catch {}
          return result;
        },
      });
    }
  } catch {}

  // Reading the result inside a player's first callback can precede a
  // load listener. Tag the actual getter result without pulling extra data.
  function observeResult(proto, property, identify) {
    const desc = Object.getOwnPropertyDescriptor(proto, property);
    if (!desc?.get || !desc.configurable) return;
    Object.defineProperty(proto, property, { ...desc, get() {
      const value = Reflect.apply(desc.get, this, []);
      try {
        if (value && typeof value === "object" && !watched.has(value)) {
          const source = identify(this);
          if (source) rememberBytes(value, source);
        }
      } catch {}
      return value;
    } });
  }
  try {
    const proto = FileReader.prototype;
    const read = proto.readAsArrayBuffer;
    const readingBlobs = new WeakMap();
    observeResult(proto, "result", reader => readingBlobs.get(reader));
    proto.readAsArrayBuffer = function readAsArrayBuffer(value) {
      const result = Reflect.apply(read, this, arguments);
      const source = origins.get(value);
      if (source) readingBlobs.set(this, source);
      else readingBlobs.delete(this);
      return result;
    };
  } catch {}

  // A player may wrap a known stream in a fresh Response. Keep native
  // construction (including subclasses, validation and static methods).
  // Unrelated responses, including other scripts' JSON, are untouched.
  try {
    if (typeof window.Response === "function") {
      window.Response = new Proxy(window.Response, {
        construct(native, args, target) {
          const result = Reflect.construct(native, args, target);
          const source = originOf(args[0]);
          if (source) {
            try { watchResponse(result, source, streamInfo.get(args[0])); } catch {}
          }
          return result;
        },
      });
    }
  } catch {}
  try {
    const add = MediaSource.prototype.addSourceBuffer;
    const append = SourceBuffer.prototype.appendBuffer;
    MediaSource.prototype.addSourceBuffer = function addSourceBuffer(mime) {
      const buffer = Reflect.apply(add, this, arguments);
      if (typeof mime === "string" && /^video\//i.test(mime)) {
        buffers.set(buffer, this);
        trackCopies();
      }
      return buffer;
    };
    SourceBuffer.prototype.appendBuffer = function appendBuffer(data) {
      const result = Reflect.apply(append, this, arguments);
      try {
        const owner = mediaOwners.get(buffers.get(this));
        const url = originOf(data);
        // An unrecognized transport fragment cannot become a direct source.
        if (owner && url) {
          const parents = owners(url);
          if (!parents || parents.size > 1) {
            // Keep an earlier unique match only if it is among the owners
            // of the shared segment. An intro alone requires confirmation.
            if (!parents?.has(ownerOf(owner))) owner.source = url;
          } else if (parents.size || /\.(mp4|webm|mov)(?:$|\?)/i.test(url)) owner.source = url;
        }
      } catch {}
      return result;
    };
  } catch {}

  function publish(request, url, value, revision) {
    if (!request || !url || !value) return;
    const size = typeof value === "string" ? value.length : value.byteLength;
    if (!size || size > LIMIT) return;
    const body = typeof value === "string" ? value : new TextDecoder().decode(value);
    if (scope !== location.href) clear();
    // Two GETs can complete in reverse order after a player renews a link.
    // An old master must never restore expired video or audio choices.
    const key = fullPlaylist(request);
    if (revision < revisions.get(key)) return;
    if (body.length <= JSON_LIMIT && body.trimStart().startsWith("<") && xmlSources(body, url)) return;
    const text = compact(body, url);
    if (!text || text.length > LIMIT) return;
    bounded(revisions, key, revision, 32);
    if (!/^#EXT-X-(?:I-FRAMES-ONLY|IMAGES-ONLY)\b/m.test(text)) linkSegments(body.trimStart(), url, request);
    const now = Date.now();
    // A repeated MPD can change a quality immediately. Suppress only
    // identical compact updates during the short burst window.
    if (text.startsWith("<MPD") && text.length <= 16384) {
      if (recentDash.get(url) === text && now - (sent.get(url) || 0) < 1500) return;
      bounded(recentDash, url, text, 8);
    } else recentDash.delete(url);
    // Let a live playlist close or signal protection even during a burst.
    const final = text.includes("#EXT-X-ENDLIST") || text.includes("METHOD=SAMPLE-AES") ||
      text.includes("<ContentProtection") || text.startsWith("<MPD") && !/\btype\s*=\s*["']dynamic["']/i.test(text.slice(0, text.indexOf(">")));
    const changedPlaylist = text.startsWith("<MPD") || text.startsWith("<SmoothStreamingMedia") || text.includes("<EssentialProperty") || text.includes("<Viewpoint") || text.includes("<Label") || text.includes("#EXT-X-GAP") || /^#EXT-X-(?:STREAM-INF|MAP|PART|SKIP):/m.test(text) ||
      /<(?:\w+:)?Period\b[\s\S]*<(?:\w+:)?Period\b/.test(text);
    if (!final && !changedPlaylist && now - (sent.get(url) || 0) < 1500) return;
    sent.set(url, now);
    if (sent.size > 32) sent.delete(sent.keys().next().value);
    const detail = JSON.stringify({ request, url, text });
    window.dispatchEvent(new CustomEvent(eventName, { detail }));
  }

  // A Cache API match need not have a corresponding network event. Keep
  // only a temporary toolbar suggestion. It must pass the normal Check.
  function cachedSource(url, bytes, page) {
    if (page !== pageStamp() || !bytes.length || bytes.length > LIMIT) return;
    const text = new TextDecoder().decode(bytes).trimStart();
    if (bytes.length <= JSON_LIMIT) {
      if (settingsPrefix.test(text) && configEndpoint(url)) return readConfig(text, url);
      if (text.startsWith("<") && xmlSources(text, url)) return;
    }
    if (/<!ENTITY|<!DOCTYPE|<(?:\w+:)?(?:ContentProtection|Protection|pssh|Laurl)\b|^\s*#EXT-X-(?:(?:SESSION-)?KEY:|I-FRAMES-ONLY|IMAGES-ONLY)/im.test(text)) return;
    const hls = /^#EXTM3U(?:\s|$)/.test(text) && /^#EXT-X-(?:STREAM-INF:|TARGETDURATION:|PART-INF:|ENDLIST)/m.test(text);
    const dash = /^(?:<\?xml[^>]*>\s*)?<(?:\w+:)?MPD\b/.test(text) && /<(?:\w+:)?(?:Period|AdaptationSet|Representation)\b/.test(text);
    if (!hls && !dash) return;
    if (scope !== location.href) clear();
    bounded(sources, url, { url, mime: hls ? "application/vnd.apple.mpegurl" : "application/dash+xml", time: Date.now() }, SOURCE_LIMIT);
  }

  async function readCopy(request, response, post, revision, page, cachePage = false) {
    if (page !== pageStamp() || !request || ![200, 206].includes(response?.status) || !response.body) return;
    const url = cachePage && !response.url ? request : address(response.url);
    if (!url) return;
    const header = name => response.headers.get(name);
    const range = response.status === 206 && rangeInfo(header("content-range"),
      header("etag") || header("last-modified"), header("content-length"));
    const length = range?.size || header("content-length");
    let mode = responseMode(url, header("content-type"), length, response.status, range, post);
    if (cachePage) {
      if (response.status !== 200 || new URL(url).origin !== location.origin ||
          !cacheCandidate(url) || Number(length) > LIMIT || !["playlist", "binary", "json"].includes(mode)) return;
      mode = "cache";
    }
    if (post && mode !== "json" && !streaming(mode) || /^attachment\b/i.test(header("content-disposition") || "")) return;
    const binaryRead = mode === "binary" || mode === "tail";
    const reader = reading < 4 && mode ? response.clone().body.getReader() : null;
    if (!cachePage && !post && (binaryRead || /^(?:video\/|application\/(?:octet-stream|mp4))/i.test(header("content-type") || "") ||
        /\.(?:m4s|mp4|ts|webm|cmfv|mov)(?:$|\?)/i.test(url) || parentsOf(request) || templates.size && owners(request)?.size)) {
      watchResponse(response, observedSource(request, url), reader && binaryRead && { url: request, range, address: url, length, page });
    }
    if (!reader) return;
    reading++;
    let stopped = false;
    const stop = () => {
      stopped = true;
      reader.cancel().catch(() => {});
    };
    activeReads.add(stop);
    const timer = setTimeout(stop, streaming(mode) ? 10000 : 2500);
    try {
      if (streaming(mode)) {
        const push = streamConfig(mode, header("content-type"), url);
        const decoder = new TextDecoder();
        let total = 0;
        while (push && !stopped) {
          const { value, done } = await reader.read();
          total += value?.byteLength || 0;
          if (stopped || page !== pageStamp() || total > JSON_LIMIT || !push(decoder.decode(value, { stream: !done }), done) || done) break;
        }
        return;
      }
      const max = mode === "json" ? JSON_LIMIT : mode === "tail" ? HEAD : LIMIT;
      let data = new Uint8Array(Math.min(HEAD, Number(length) || 4096));
      let size = 0, target = mode === "binary" ? HEAD : max, expansions = 0;
      let binary = false;
      while (!stopped) {
        const part = await reader.read();
        if (stopped || page !== pageStamp()) return;
        if (part.done) {
          if (cachePage) return cachedSource(url, data.subarray(0, size), page);
          examine(request, url, mode, data.subarray(0, size), length, range, revision);
          return;
        }
        let used = 0;
        while (used < part.value.length) {
          const take = Math.min(part.value.length - used, target - size);
          if (size + take > data.length) {
            const expanded = new Uint8Array(Math.min(target, Math.max(size + take, data.length * 2)));
            expanded.set(data);
            data = expanded;
          }
          data.set(part.value.subarray(used, used + take), size);
          used += take;
          if (size < 16 && size + take >= 16) {
            const prefix = new TextDecoder().decode(data.subarray(0, 16)).trimStart();
            const config = !range && !(Number(length) > JSON_LIMIT) && settingsPrefix.test(prefix) && configEndpoint(url);
            binary = mode === "binary" && !config && !/^(?:#EXTM3U|<)/.test(prefix);
            if (binary && data[0] !== 26 && !movieStart(data) && !legacyPrefix(data)) return;
            if ((mode === "playlist" || cachePage) && !config && !/^(?:#EXTM3U|<)/.test(prefix)) return;
            if (!binary) target = config ? JSON_LIMIT : max;
          }
          size += take;
          if (size < target) continue;
          if (binary && expansions < 5) {
            const info = {};
            if (!binarySignature(data.subarray(0, size), Number(length), info) && info.more > target) {
              target = info.more;
              expansions++;
              continue;
            }
          }
          if (binary || mode === "tail") {
            examine(request, url, mode, data.subarray(0, size), length, range, revision);
            return;
          }
          if (used < part.value.length) return;
          break;
        }
      }
    } finally {
      clearTimeout(timer);
      activeReads.delete(stop);
      stop();
      reading--;
    }
  }

  function cacheCandidate(url) {
    const parsed = new URL(url);
    return parsed.origin === location.origin && !/\/(?:chat|inbox|messages?|notifications?|account|auth|profile)(?:\/|$)/i.test(parsed.pathname) &&
      (configEndpoint(url) || /\.(?:m3u8?|mpd|smil?|xspf|asx|rss|atom)$/i.test(parsed.pathname));
  }

  // Never open, enumerate, populate or search a cache. Observe only named
  // GET hits requested by the page. Return the native promise unchanged.
  for (const [api, method] of [["Cache", "match"], ["CacheStorage", "match"], ["Cache", "matchAll"]]) {
    try {
      const proto = window[api]?.prototype, original = proto?.[method];
      if (typeof original !== "function") continue;
      proto[method] = function (input) {
        const result = Reflect.apply(original, this, arguments);
        try {
          if (input == null || typeof input !== "string" &&
              !(typeof Request === "function" && input instanceof Request && input.method === "GET") && !(input instanceof URL)) return result;
          const request = address(typeof input === "string" ? input : input.href || input.url);
          if (!request || !cacheCandidate(request)) return result;
          const page = pageStamp();
          result.then(value => {
            const replies = method === "matchAll" ? value.slice(0, 4) : [value];
            for (const reply of replies) if (reply) readCopy(request, reply, false, 0, page, true).catch(() => {});
          }).catch(() => {});
        } catch {}
        return result;
      };
    } catch {}
  }

  // Keep the native promise, its response object, and the caller's exception
  // behavior. A locked body or frozen prototype just disables this fallback.
  try {
    const original = window.fetch;
    if (typeof original === "function") window.fetch = function fetch(input, init) {
      const promise = Reflect.apply(original, this, arguments);
      try {
        const method = String(init?.method || input?.method || "GET").toUpperCase();
        if ((method === "POST" || method === "PUT") && looksLikeLicenseBody(init?.body)) {
          announceLicense(input?.url || input, licenseHeaders(init?.headers));
        }
        if (method === "GET" || method === "POST") {
          const request = address(input?.url || input);
          const revision = ++requestNumber, page = pageStamp();
          promise.then(resp => readCopy(request, resp, method === "POST", revision, page)).catch(() => {});
        }
      } catch {}
      return promise;
    };
  } catch {}

  try {
    const proto = XMLHttpRequest.prototype;
    const open = proto.open;
    const pending = new WeakMap();
    try {
      observeResult(proto, "response", xhr => {
        const op = pending.get(xhr);
        if (!op?.request || op.page !== pageStamp() || op.post || xhr.readyState !== 4 || ![200, 206].includes(xhr.status) ||
            !["arraybuffer", "blob"].includes(xhr.responseType)) return;
        const url = address(xhr.responseURL);
        if (url) return observedSource(op.request, url);
      });
    } catch {}
    function loaded() {
      try {
        const { request, post, revision, page } = pending.get(this) || {};
        if (page !== pageStamp() || !request || ![200, 206].includes(this.status) || !["", "text", "arraybuffer", "blob", "json", "document"].includes(this.responseType)) return;
        const url = address(this.responseURL);
        if (!url) return;
        const header = name => this.getResponseHeader(name);
        const range = this.status === 206 && rangeInfo(header("content-range"),
          header("etag") || header("last-modified"), header("content-length"));
        const length = range?.size || header("content-length");
        const mode = responseMode(url, header("content-type"), length, this.status, range, post);
        if (post && mode !== "json" && !streaming(mode)) return;
        if (!post && ["blob", "arraybuffer"].includes(this.responseType) && this.response) rememberBytes(this.response, observedSource(request, url));
        if (!mode || /^attachment\b/i.test(this.getResponseHeader("content-disposition") || "")) return;
        if ((mode === "binary" || mode === "tail") && ["blob", "arraybuffer"].includes(this.responseType)) {
          inspectTail(request, url, this.response, range, length).catch(() => {});
        }
        if (streaming(mode)) {
          const push = streamConfig(mode, header("content-type"), url);
          const data = this.response;
          const size = data?.byteLength || data?.size || data?.length;
          if (!push || !size || size > JSON_LIMIT) return;
          if (typeof data === "string") push(data, true);
          else if (this.responseType === "arraybuffer") push(new TextDecoder().decode(data), true);
          else if (this.responseType === "blob") data.text().then(text => page === pageStamp() && push(text, true)).catch(() => {});
        } else if (this.responseType === "document") {
          // Accept only recognized playlist roots. Reuse the same
          // bounded field filter as a text response.
          const doc = this.response;
          const root = doc?.documentElement;
          if (post || this.status !== 200 || doc?.doctype || !root || !/^(?:MPD|smil|playlist|SmoothStreamingMedia|rss|feed|asx)$/i.test(root.localName) ||
              !["playlist", "binary"].includes(mode) || Number(length) > LIMIT) return;
          publish(request, url, root.outerHTML, revision);
        } else if (this.responseType === "json") {
          if (mode === "json" || this.status === 200 && (mode === "playlist" || mode === "binary") &&
              !(Number(length) > JSON_LIMIT) && configEndpoint(url)) readConfig(this.response, url, null, revision);
        } else if (this.responseType === "blob") {
          const blob = this.response;
          if (blob && (blob.size <= LIMIT || mode === "binary" || mode === "tail") && reading < 4) {
            reading++;
            const part = mode === "binary" || mode === "tail" ? blob.slice(0, HEAD) : blob;
            part.arrayBuffer().then(value => page === pageStamp() && examine(request, url, mode, value, length || blob.size, range, revision))
              .catch(() => {}).finally(() => reading--);
          }
        } else if (this.responseType === "arraybuffer" && (mode === "binary" || mode === "tail")) {
          const bytes = new Uint8Array(this.response);
          examine(request, url, mode, bytes.subarray(0, HEAD), length || bytes.length, range, revision);
        } else examine(request, url, mode, this.response, length, range, revision);
      } catch {}
    }
    proto.open = function openRequest(method, url) {
      const result = Reflect.apply(open, this, arguments);
      try {
        if (!pending.has(this)) this.addEventListener("load", loaded, true);
        const verb = String(method).toUpperCase();
        pending.set(this, verb === "GET" || verb === "POST" ? { request: address(url), post: verb === "POST", revision: ++requestNumber, page: pageStamp() } : null);
      } catch {}
      return result;
    };
    const xhrHeaders = new WeakMap();
    const setHeader = proto.setRequestHeader;
    if (typeof setHeader === "function") proto.setRequestHeader = function setRequestHeader(name, value) {
      try {
        const list = xhrHeaders.get(this) || {};
        if (Object.keys(list).length < 24 && typeof name === "string" && typeof value === "string" && name.length <= 128 && value.length <= 8192) list[name] = value;
        xhrHeaders.set(this, list);
      } catch {}
      return Reflect.apply(setHeader, this, arguments);
    };
    const sendBody = proto.send;
    if (typeof sendBody === "function") proto.send = function send(body) {
      try {
        const op = pending.get(this);
        if (op?.post && looksLikeLicenseBody(body)) announceLicense(op.request, licenseHeaders(xhrHeaders.get(this)));
      } catch {}
      return Reflect.apply(sendBody, this, arguments);
    };
  } catch {}
})();
