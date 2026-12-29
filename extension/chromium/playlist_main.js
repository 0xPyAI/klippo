// Page world, early enough for players initialized before DOMContentLoaded.
// Observe only successful GET responses the player itself received. Do not
// change a request, consume the original response, or use extension APIs.
(() => {
  if (/(^|\.)(?:youtube(?:-nocookie)?|googlevideo)\.com$/i.test(location.hostname)) return;
  const LIMIT = 512 * 1024;
  const eventName = "klippo-playlist-response";
  const sent = new Map();
  let reading = 0;
  window.addEventListener?.("pagehide", () => sent.clear());

  function address(value) {
    try {
      const url = new URL(value, document.baseURI);
      if (!/^https?:$/.test(url.protocol) || url.username || url.password || url.href.length > 8192 ||
          /(^|\.)googlevideo\.com$/i.test(url.hostname)) return "";
      url.hash = "";
      return url.href;
    } catch { return ""; }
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
      return lines.join("\n");
    }
    const xml = head.replace(/^<\?xml[^>]*>/i, "").replace(/<!--[\s\S]*?-->/g, "").trimStart();
    if (!/^<(?:\w+:)?MPD(?:\s|>)/.test(xml)) return "";
    const result = [];
    for (const match of text.matchAll(/<(\/?)(?:\w+:)?(MPD|Period|AdaptationSet|Representation|Role|ContentProtection)\b([^>]*)>/g)) {
      const [, end, name, attrs] = match;
      if (end) result.push("</" + name + ">");
      else {
        const fields = attrs.match(/\s(?:type|duration|mediaPresentationDuration|contentType|mimeType|width|height|bandwidth|codecs|lang|value)\s*=\s*(?:"[^"]*"|'[^']*')/g);
        result.push("<" + name + (name === "ContentProtection" ? "" : (fields || []).join("")) + (attrs.endsWith("/") ? "/>" : ">"));
      }
      if (result.length > 4000) return "";
    }
    return result.join("");
  }

  function publish(request, url, value) {
    if (!request || !url || !value) return;
    const size = typeof value === "string" ? value.length : value.byteLength;
    if (!size || size > LIMIT) return;
    const text = compact(typeof value === "string" ? value : new TextDecoder().decode(value));
    if (!text || text.length > LIMIT) return;
    const now = Date.now();
    // Let a live playlist close or signal protection even during a burst.
    const final = text.includes("#EXT-X-ENDLIST") || text.includes("METHOD=SAMPLE-AES");
    if (!final && now - (sent.get(url) || 0) < 1500) return;
    sent.set(url, now);
    if (sent.size > 32) sent.delete(sent.keys().next().value);
    const detail = JSON.stringify({ request, url, text });
    window.dispatchEvent(new CustomEvent(eventName, { detail }));
  }

  async function readCopy(request, response) {
    if (!request || reading >= 4 || response?.status !== 200 || !response.body) return;
    const url = address(response.url);
    if (!candidate(url, response.headers.get("content-type"), response.headers.get("content-length"))) return;
    const reader = response.clone().body.getReader();
    reading++;
    let stopped = false;
    const stop = () => {
      stopped = true;
      reader.cancel().catch(() => {});
    };
    const timer = setTimeout(stop, 2500);
    try {
      const decoder = new TextDecoder();
      let size = 0, text = "";
      while (!stopped) {
        const part = await reader.read();
        if (part.done) {
          if (!stopped) publish(request, url, text + decoder.decode());
          return;
        }
        size += part.value.byteLength;
        if (size > LIMIT) return;
        text += decoder.decode(part.value, { stream: true });
        if (text.length >= 16 && !/^\s*(?:#EXTM3U|<)/.test(text)) return;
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
        if (!request || this.status !== 200 || !["", "text", "arraybuffer", "blob"].includes(this.responseType)) return;
        const url = address(this.responseURL);
        if (!candidate(url, this.getResponseHeader("content-type"), this.getResponseHeader("content-length"))) return;
        if (this.responseType === "blob") {
          const blob = this.response;
          if (blob?.size <= LIMIT && reading < 4) {
            reading++;
            blob.arrayBuffer().then(value => publish(request, url, value)).catch(() => {}).finally(() => reading--);
          }
        } else publish(request, url, this.response);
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
