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
  let requestNumber = 0;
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
  let scope = location.href;

  function clear() {
    for (const cache of [sent, revisions, sources, objects, playlists, openings, liveMaps, definitions, templates, ranges]) cache.clear();
    scope = location.href;
  }
  function bounded(cache, key, value, max) {
    cache.delete(key);
    cache.set(key, value);
    if (cache.size > max) cache.delete(cache.keys().next().value);
  }

  function configuration(data, base, output) {
    const direct = /^(?:file|src|url|contentUrl|video_?url|hls_?url|dash_?url|playback_?url|manifest_?url|mp4|hls|dash|progressive)$/i;
    // A lesson, edge or other container can have unrelated links. Recurse
    // through it without granting a bare "url" the status of a video.
    const wrappers = /^(?:data|props|pageProps|config|results?|payload|courses?|lessons?|modules?|chapters?|lectures?|episodes?|items?|edges?|nodes?|attributes|viewer)$/i;
    const groups = /^(?:player|playerConfig|media|videos?|sources?|playback|stream(?:s|ingData)?|formats|files|playlist|renditions|variants|hls|dash|progressive)$/i;
    // GraphQL fields can name the operation (getLesson, videoById).
    // A lesson wrapper still cannot nominate a bare URL as a video.
    const operation = /^(?:get|fetch|find|load|query)?_?(video|player|playback|lesson|lecture|module|course|episode|recording|chapter|clip)s?(?:_?by_?(?:id|uuid|slug|key))?$/i;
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
      if (!obj || depth > 12 || remaining-- < 1 || output.size >= 16) return;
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
        } else if (value && typeof value === "object") {
          const op = key.length <= 64 && operation.exec(key);
          const group = groups.test(key) || op && /^(?:video|player|playback|clip|recording)$/i.test(op[1]);
          if (group || op || wrappers.test(key)) {
            visit(value, depth + 1, group || video && /^(?:edges?|nodes?|items?|attributes|data)$/i.test(key));
          }
        } else if (groups.test(key)) {
          visit(value, depth + 1, true);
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
    if (status === 200 && /^application\/(?:[a-z0-9.-]+\+)?json$/.test(type) && !(Number(length) > JSON_LIMIT) &&
        /(?:player|config|playback|video|stream|manifest|source|media|playlist|watch|episode|course|lecture|lesson|graphql|\/gql\b)/i.test(path)) return "json";
    if (/^(?:(?:application|binary)\/octet-stream|application\/(?:mp4|force-download))?$/.test(type) &&
        (!/\.[a-z0-9]{1,5}$/i.test(path) || /\.(?:bin|dat|php|asp|aspx|ashx|cgi|jsp|do|svc)$/i.test(path)) &&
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
      const box = boxAt(view, i, size ? size - i : 0);
      if (!box) return "";
      const type = head.slice(i + 4, i + 8);
      if (type === "moof" || type === "styp" || type === "pssh") return "";
      if (!payload && tail && ["moov", "free", "skip", "wide", "uuid"].includes(type) && i + box.length + 16 > bytes.length) {
        const next = Math.min(size || Infinity, i + box.length + 16);
        if (next <= INDEX_LIMIT && next > bytes.length) tail.more = next;
      }
      if (type === "moov") movie = videoIndex(head.slice(i + box.header, i + box.length));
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
  async function inspectTail(request, url, value, range, extend = false) {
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
        if (at > 0 && at < size) joinRanges(request, url, { ...range, start: range.start + at }, await read(at));
        return;
      }
      let tail = {};
      const total = range?.size || size;
      if (binarySignature(await read(0), total, tail)) return;
      // Fetch already extended its clone when needed. XHR supplies its
      // own buffer, so follow only declared leading box boundaries here.
      for (let n = 0; extend && n < 5 && tail.more && tail.more <= size; n++) {
        const sample = await read(0, tail.more);
        tail = {};
        if (binarySignature(sample, total, tail)) return videoSignature(request, url, "video/mp4");
      }
      if (!tail.offset || tail.offset + 8 > size) return;
      if (tailHasVideo(await read(tail.offset), tail.offset, total)) videoSignature(request, url, "video/mp4");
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
      if (mime) {
        videoSignature(request, url, mime);
        return;
      }
    }
    if (mode === "json") {
      if (bytes && bytes.length > JSON_LIMIT) return;
      readConfig(bytes ? new TextDecoder().decode(bytes) : value, url);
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
    if (/^video\/|^audio\//.test(type)) return /\.(?:m3u8?|mpd)$/i.test(path);
    if (/^(?:text\/(?:plain|xml)|application\/xml)$/.test(type)) return true;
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
    if (/^#EXTM3U(?:\s|$)/.test(head) && /^#EXT-X-(?:STREAM-INF|TARGETDURATION|MEDIA-SEQUENCE|PART-INF|ENDLIST|I-FRAME-STREAM-INF)\b/m.test(text)) {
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
        else if (/^#EXT-X-(?:ENDLIST|PLAYLIST-TYPE|TARGETDURATION|BYTERANGE|MEDIA-SEQUENCE|PART-INF)\b/.test(line)) lines.push(line);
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
    const patterns = [], stack = [];
    let entries = 0;
    const xml = s => s.replace(/&amp;/g, "&").replace(/&quot;/g, '"').replace(/&apos;/g, "'");
    function register(value, node) {
      if (!value || value.length > 8192 || node.audio || !node.base ||
          (node.id?.length || 0) > 256 || (node.bandwidth?.length || 0) > 32 ||
          value.includes("__klippo_num__") || value.split("$", 19).length > 17) return;
      const url = resolve(value.replace(/\$(RepresentationID|Bandwidth|Number|Time)(?:%0(\d{1,2})d)?\$/g, (all, key, width) => {
        if (key === "Number" || key === "Time") return "__klippo_num__";
        const field = key === "RepresentationID" ? node.id : node.bandwidth;
        return field ? field.padStart(Number(width) || 0, "0") : all;
      }), node.base);
      if (!url || /\$[\w%]+\$/.test(url)) return;
      const parts = url.split("__klippo_num__");
      if (parts.length === 1) link(url, base, entries++ < 12);
      else if (parts.length === 2 && patterns.length < 96) patterns.push(parts);
    }
    // Track inherited BaseURL and SegmentTemplate declarations per scope.
    // Ignore unsupported XML and audio rather than matching a loose suffix.
    let count = 0;
    const source = text.replace(/<!--[\s\S]*?-->/g, "");
    for (const m of source.matchAll(/<(\/?)(?:\w+:)?(MPD|Period|AdaptationSet|Representation|BaseURL|SegmentTemplate|SegmentURL|SegmentBase)\b([^>]*)>([^<]*)/g)) {
      if (++count > 8000 || stack.length > 20) break;
      const [, closing, tag, raw, body] = m;
      if (closing) {
        if (stack.at(-1)?.tag === tag) stack.pop().finish();
        continue;
      }
      if (raw.length > 16384) continue;
      const attrs = Object.fromEntries(Array.from(raw.matchAll(/\s(\w+)\s*=\s*(?:"([^"]*)"|'([^']*)')/g), a => [a[1], xml(a[2] ?? a[3])]));
      const parent = stack.at(-1);
      if (tag === "BaseURL") {
        if (parent && body.trim()) parent.base = resolve(xml(body.trim()), parent.base);
      } else if (tag === "SegmentTemplate") {
        if (parent && attrs.media) parent.template = attrs.media;
      } else if (tag === "SegmentURL") {
        if (parent) register(attrs.media, parent);
      } else if (tag === "SegmentBase") {
        if (parent) parent.single = true;
      } else {
        const node = { tag, base: parent?.base ?? base, template: parent?.template, id: attrs.id,
          bandwidth: attrs.bandwidth, single: parent?.single,
          audio: parent?.audio || /^(audio|text|application)/i.test(attrs.contentType || attrs.mimeType || ""),
          finish() {
            if (tag !== "Representation" || !this.base) return;
            if (this.template) register(this.template, this);
            else if (this.single || /\.(?:mp4|webm)(?:\?|$)/i.test(this.base)) register(this.base, this);
          } };
        if (raw.endsWith("/")) node.finish();
        else stack.push(node);
      }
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
    if (ArrayBuffer.isView(value)) origins.set(value.buffer, source);
  }

  function watchBody(body, source) {
    if (!body || watched.has(body)) return;
    watched.add(body);
    function watchReader(reader, method) {
      if (!reader || watched.has(reader)) return;
      watched.add(reader);
      observe(reader, method, promise => promise.then(({ done, value }) => {
        if (!done) rememberBytes(value, source);
      }).catch(() => {}));
    }
    observe(body, "getReader", reader => watchReader(reader, "read"));
    observe(body, "tee", streams => { for (const stream of streams) watchBody(stream, source); });
    for (const name of ["values", Symbol.asyncIterator]) observe(body, name, iterator => watchReader(iterator, "next"));
  }

  function watchResponse(response, source, binary) {
    if (watched.has(response)) return;
    watched.add(response);
    watchBody(response.body, source);
    observe(response, "clone", copy => {
      // Cloning splits the original body and can replace the stream.
      watchBody(response.body, source);
      watchResponse(copy, source, binary);
    });
    for (const method of ["blob", "arrayBuffer", "bytes"]) {
      observe(response, method, promise => promise.then(value => {
        rememberBytes(value, source);
        if (binary) return inspectTail(binary.url, binary.address, value, binary.range);
      }).catch(() => {}));
    }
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
    const text = compact(body, url);
    if (!text || text.length > LIMIT) return;
    bounded(revisions, key, revision, 32);
    linkSegments(body.trimStart(), url, request);
    const now = Date.now();
    // Let a live playlist close or signal protection even during a burst.
    const final = text.includes("#EXT-X-ENDLIST") || text.includes("METHOD=SAMPLE-AES") ||
      text.includes("<ContentProtection") || text.startsWith("<MPD") && !/\btype\s*=\s*["']dynamic["']/i.test(text.slice(0, text.indexOf(">")));
    const changedPlaylist = /^#EXT-X-(?:STREAM-INF|MAP|PART|SKIP):/m.test(text) ||
      /<(?:\w+:)?Period\b[\s\S]*<(?:\w+:)?Period\b/.test(text);
    if (!final && !changedPlaylist && now - (sent.get(url) || 0) < 1500) return;
    sent.set(url, now);
    if (sent.size > 32) sent.delete(sent.keys().next().value);
    const detail = JSON.stringify({ request, url, text });
    window.dispatchEvent(new CustomEvent(eventName, { detail }));
  }

  async function readCopy(request, response, post, revision) {
    if (!request || ![200, 206].includes(response?.status) || !response.body) return;
    const url = address(response.url);
    if (!url) return;
    const header = name => response.headers.get(name);
    const range = response.status === 206 && rangeInfo(header("content-range"),
      header("etag") || header("last-modified"), header("content-length"));
    const length = range?.size || header("content-length");
    const mode = inspectMode(url, response.headers.get("content-type"), length, response.status, range);
    if (post && mode !== "json" || /^attachment\b/i.test(header("content-disposition") || "")) return;
    const binaryRead = mode === "binary" || mode === "tail";
    const reader = reading < 4 && mode ? response.clone().body.getReader() : null;
    if (!post && (binaryRead || /^(?:video\/|application\/(?:octet-stream|mp4))/i.test(header("content-type") || "") ||
        /\.(?:m4s|mp4|ts|webm|cmfv|mov)(?:$|\?)/i.test(url) || parentsOf(request) || templates.size && owners(request)?.size)) {
      watchResponse(response, observedSource(request, url), reader && binaryRead && { url: request, range, address: url });
    }
    if (!reader) return;
    reading++;
    let stopped = false;
    const stop = () => {
      stopped = true;
      reader.cancel().catch(() => {});
    };
    const timer = setTimeout(stop, 2500);
    try {
      const max = mode === "json" ? JSON_LIMIT : mode === "tail" ? HEAD : LIMIT;
      let data = new Uint8Array(Math.min(HEAD, Number(length) || 4096));
      let size = 0, target = mode === "binary" ? HEAD : max, expansions = 0;
      let binary = false;
      while (!stopped) {
        const part = await reader.read();
        if (stopped) return;
        if (part.done) {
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
            binary = mode === "binary" && !/^(?:#EXTM3U|<)/.test(prefix);
            if (binary && !(data[0] === 26 || (data[4] === 102 && data[5] === 116))) return;
            if (mode === "playlist" && !/^(?:#EXTM3U|<)/.test(prefix)) return;
            if (!binary) target = max;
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
        const method = String(init?.method || input?.method || "GET").toUpperCase();
        if (method === "GET" || method === "POST") {
          const request = address(input?.url || input);
          const revision = ++requestNumber;
          promise.then(resp => readCopy(request, resp, method === "POST", revision)).catch(() => {});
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
        const { request, post, revision } = pending.get(this) || {};
        if (!request || ![200, 206].includes(this.status) || !["", "text", "arraybuffer", "blob", "json"].includes(this.responseType)) return;
        const url = address(this.responseURL);
        if (!url) return;
        const header = name => this.getResponseHeader(name);
        const range = this.status === 206 && rangeInfo(header("content-range"),
          header("etag") || header("last-modified"), header("content-length"));
        const length = range?.size || header("content-length");
        const mode = inspectMode(url, this.getResponseHeader("content-type"), length, this.status, range);
        if (post && mode !== "json") return;
        if (!post && ["blob", "arraybuffer"].includes(this.responseType) && this.response) origins.set(this.response, observedSource(request, url));
        if (!mode || /^attachment\b/i.test(this.getResponseHeader("content-disposition") || "")) return;
        if ((mode === "binary" || mode === "tail") && ["blob", "arraybuffer"].includes(this.responseType)) {
          inspectTail(request, url, this.response, range, true).catch(() => {});
        }
        if (this.responseType === "json") {
          if (mode === "json") readConfig(this.response, url);
        } else if (this.responseType === "blob") {
          const blob = this.response;
          if (blob && (blob.size <= LIMIT || mode === "binary" || mode === "tail") && reading < 4) {
            reading++;
            const part = mode === "binary" || mode === "tail" ? blob.slice(0, HEAD) : blob;
            part.arrayBuffer().then(value => examine(request, url, mode, value, length || blob.size, range, revision))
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
        pending.set(this, verb === "GET" || verb === "POST" ? { request: address(url), post: verb === "POST", revision: ++requestNumber } : null);
      } catch {}
      return result;
    };
  } catch {}
})();
