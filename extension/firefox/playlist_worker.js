// Prefer the small playlist the player received. A pending entry contains
// only request identity, never a response, request headers or credentials.
const pendingPlaylists = new Map();
const originalReads = new WeakSet();
const runningReads = new WeakMap();
const refreshing = new WeakMap();
const liveHeaders = new WeakMap();
const replaced = new Map();

function retireLink(tabId, key, frames) {
  finishWaiting(tabId, key);
  inspected.get(tabId)?.delete(key);
  if (!replaced.has(tabId)) replaced.set(tabId, new Map());
  const old = replaced.get(tabId);
  old.set(key, { at: Date.now(), frames });
  if (old.size > MAX_ITEMS * 2) old.delete(old.keys().next().value);
}

function staleLink(tabId, key, frameId) {
  const old = replaced.get(tabId);
  const record = old?.get(key);
  if (!record) return false;
  if (Date.now() - record.at >= 120000) {
    old.delete(key);
    if (!old.size) replaced.delete(tabId);
    return false;
  }
  return !record.frames?.length || !Number.isInteger(frameId) || record.frames.includes(frameId);
}

// Compare only the stable fields. Never reconstruct a URL to send to
// the host. A generic endpoint with an opaque token alone is ambiguous.
function signedIdentity(address) {
  if (!address?.includes("?")) return "";
  const url = webAddress(address);
  if (!url || url.hash) return "";
  let signed = false;
  const stable = [];
  for (const [name, value] of url.searchParams) {
    if (/^(?:sig(?:nature)?|expires?|expiry|exp|token|policy|key-pair-id|hdnea|hdnts|auth[_-]?key|x-(?:amz|goog)-(?:signature|credential|security-token|date|expires))$/i.test(name)) {
      signed = true;
    } else stable.push([name, value]);
  }
  // A filename, quality, codec or byte count alone cannot identify
  // the clip behind an opaque token. Keep both choices in that case.
  if (!signed || !stable.some(([name, value]) => value &&
      /^(?:id|v|(?:asset|video|media|clip|lesson|file|stream|recording|content)(?:[_-]?id)?)$/i.test(name))) return "";
  return JSON.stringify([url.origin, url.pathname, stable]);
}

function replaceSignedLink(tabId, list, item) {
  if (item.parent || item.instagram || item.element || item.frames?.length !== 1) return;
  const signature = signedIdentity(item.url);
  if (!signature) return;
  for (const old of list.slice()) {
    if (old.kind !== item.kind || old.parent || old.instagram || old.encrypted || old.key === item.key ||
        old.frames?.length !== 1 || old.frames[0] !== item.frames[0] || signedIdentity(old.url) !== signature) continue;
    if (old.size && item.size && old.size !== item.size) continue;
    runningReads.get(old)?.abort();
    retireRenditions(tabId, old.key);
    retireLink(tabId, old.key, old.frames);
    const i = list.indexOf(old);
    if (i >= 0) list.splice(i, 1);
  }
}

// Retire only alternatives owned by this master. Keep unrelated players,
// including another frame that happens to have the same quality names.
function retireRenditions(tabId, master, keep = new Set()) {
  const list = media.get(tabId);
  if (!list) return;
  const frames = list.find(item => item.key === master)?.frames;
  for (let i = list.length - 1; i >= 0; i--) {
    const item = list[i];
    if (item.parent !== master || keep.has(item.key)) continue;
    runningReads.get(item)?.abort();
    retireLink(tabId, item.key, frames || item.frames);
    list.splice(i, 1);
  }
  for (const [key, detail] of audioDetails.get(tabId) || []) {
    if (detail.parent === master && !keep.has(key)) {
      // The old sound can arrive for the first time after its replacement.
      retireLink(tabId, key, frames);
      audioDetails.get(tabId).delete(key);
      audioPlaylists.get(tabId)?.delete(key);
    }
  }
}

function playlistBusy(tabId, item) {
  return refreshing.has(item) || item.parent && media.get(tabId)?.some(m => m.key === item.parent && refreshing.has(m));
}

function forgetPlaylists(tabId) {
  replaced.delete(tabId);
  binaryResponses.delete(tabId);
  const waiting = pendingPlaylists.get(tabId);
  if (waiting) for (const record of waiting.values()) clearTimeout(record.timer);
  pendingPlaylists.delete(tabId);
  for (const entry of media.get(tabId) || []) runningReads.get(entry)?.abort();
}

function finishWaiting(tabId, key) {
  const waiting = pendingPlaylists.get(tabId);
  const record = waiting?.get(key);
  if (!record) return;
  clearTimeout(record.timer);
  waiting.delete(key);
  if (!waiting.size) pendingPlaylists.delete(tabId);
}

function scheduleFallback(tabId, key, record, delay) {
  clearTimeout(record.timer);
  record.timer = setTimeout(() => {
    if (pendingPlaylists.get(tabId)?.get(key) !== record) return;
    finishWaiting(tabId, key);
    const entry = media.get(tabId)?.find(i => i.key === key);
    if (!entry || originalReads.has(entry)) return;
    if (entry.kind === "hls") inspectPlaylist(tabId, key);
    if (entry.kind === "dash") inspectManifest(tabId, key);
  }, delay);
}

// Fetch and XHR produce xmlhttprequest webRequest events. Native media
// requests do not pass through the page reader, so inspect them normally.
function awaitPlayerPlaylist(details, item) {
  if (details.type !== "xmlhttprequest" || details.method !== "GET" || details.statusCode !== 200 ||
      !["hls", "dash"].includes(item.kind) || !Number.isInteger(details.frameId) || details.frameId < 0) return;
  const { tabId, frameId, requestId, documentId } = details;
  const { key } = item;
  if (pendingPlaylists.get(tabId)?.has(key)) return;
  if (!pendingPlaylists.has(tabId)) pendingPlaylists.set(tabId, new Map());
  const waiting = pendingPlaylists.get(tabId);
  if (waiting.size >= MAX_ITEMS) return;
  const record = { frameId, requestId, documentId };
  waiting.set(key, record);
  // Without a request ID there is no way to match a completion callback.
  scheduleFallback(tabId, key, record, requestId == null ? 450 : 15000);
}

function playerRequestFinished(details) {
  const waiting = pendingPlaylists.get(details.tabId);
  if (!waiting) return;
  const key = mediaKey(details.url);
  const record = waiting.get(key);
  if (!record || record.requestId !== details.requestId) return;
  if (details.error) finishWaiting(details.tabId, key);
  else scheduleFallback(details.tabId, key, record, 650);
}

// A page event is untrusted. Require evidence for this HTTP request in the
// sender's frame. The event cannot initiate a fetch, a cookie lookup or a
// download. Only the resulting media records survive the inspection.
async function playerPlaylist(msg, sender) {
  const tabId = sender.tab?.id;
  const frameId = sender.frameId;
  if (!Number.isInteger(tabId) || tabId < 0 || !Number.isInteger(frameId) || frameId < 0 ||
      typeof msg.url !== "string" || msg.url.length > 8192 || typeof msg.text !== "string" ||
      msg.text.length > 512 * 1024) return { ok: false };
  const url = playerAddress(msg.url);
  if (!url || url !== msg.url || mediaPart(url, "") || flaticonRequest(url)) return { ok: false };
  const key = mediaKey(url);
  const kind = playlistSignature(msg.text);
  if (!kind) return { ok: false };
  await restored;
  const record = pendingPlaylists.get(tabId)?.get(key);
  if (staleLink(tabId, key, frameId)) return { ok: false };
  if (record && (record.frameId !== frameId || (record.documentId && sender.documentId && record.documentId !== sender.documentId))) return { ok: false };
  if (!record && msg.observed !== true) return { ok: false };
  const entry = media.get(tabId)?.find(m => m.key === key);
  if (entry && (entry.kind !== kind || entry.encrypted ||
      !record && entry.frames?.length && !entry.frames.includes(frameId))) return { ok: false };
  const request = msg.observed && typeof msg.request === "string" && msg.request.length <= 8192 && playerAddress(msg.request);
  if (request && request !== url && !record) return { ok: false };
  // A live URL can finish or start signalling protection. Invalidate
  // earlier choices before any async work so stale rows cannot be sent.
  if (originalReads.has(entry) || kind === "dash" && entry) {
    // Session storage restores media rows but cannot restore WeakSets.
    // Retire the old rows even on the first response after a restart.
    const protection = kind === "hls" ? msg.text.includes("METHOD=SAMPLE-AES") : /<(?:\w+:)?ContentProtection[\s>/]/.test(msg.text);
    // Repeated MPDs may change any representation, including audio,
    // frame rate or bitrate, without changing the manifest address.
    if (kind === "hls") {
      // A new response at the same URL can replace signed qualities or
      // introduce a new map after playback has begun.
      const seq = /^#EXT-X-MEDIA-SEQUENCE:(\d+)/m.exec(msg.text);
      if (!protection && seq && +seq[1] < entry.hlsSequence) {
        finishWaiting(tabId, key);
        return { ok: true };
      }
      delete entry.unsupported;
    }
    if (kind === "dash") {
      refreshing.delete(entry);
      retireRenditions(tabId, key);
      delete entry.previewPlaylist;
      delete entry.smooth;
      delete entry.needsCaptureFormats;
      entry.hidden = false;
      entry.encrypted = protection;
      entry.live = false;
      delete entry.unsupported;
      delete entry.multiLive;
      delete entry.requiresDash;
      delete entry.duration;
    }
    originalReads.delete(entry);
  }
  finishWaiting(tabId, key);
  const referer = mediaAddress(sender.url) || mediaAddress(sender.tab.url);
  const item = { key, url: key, kind, mime: manifestMime(kind), ...mediaFrames(frameId),
    ...(request && request !== url && { requestUrl: mediaKey(request) }), referer, time: Date.now() };
  await usePlaylist(tabId, item, msg.text, url);
  return { ok: true };
}

async function usePlaylist(tabId, item, text, base) {
  const key = item.key;
  // The callers have already waited for session restoration. Claim
  // this revision synchronously, before another response can arrive.
  storeMedia(tabId, item, true);
  const entry = media.get(tabId)?.find(m => m.key === key);
  if (!entry || originalReads.has(entry) && entry.kind !== "hls") return;
  originalReads.add(entry);
  runningReads.get(entry)?.abort();
  tabSet(inspected, tabId).add(key);
  const revision = {};
  refreshing.set(entry, revision);
  const current = () => refreshing.get(entry) === revision && media.get(tabId)?.includes(entry);
  try {
    const source = { entry, text, base, current };
    if (entry.kind === "hls") await inspectPlaylist(tabId, key, source);
    if (entry.kind === "dash") await inspectManifest(tabId, key, source);
  } finally {
    if (refreshing.get(entry) === revision) refreshing.delete(entry);
  }
}

// A short request from the popup discovers embedded pages even after an
// MV3 worker restart. Use the browser's sender frame ID, never a page ID.
// No frame URLs or suggestion lists are persisted.
const hintRequests = new Map();
let hintSequence = 0;

function collectFrameHints(msg, sender) {
  const pending = hintRequests.get(msg.id);
  if (!pending || pending.tabId !== sender.tab?.id || pending.frames.size >= 12 ||
      !Number.isInteger(sender.frameId) || sender.frameId <= 0 || pending.frames.has(sender.frameId)) return;
  const page = mediaAddress(sender.url);
  if (!page || page !== msg.page || flaticonRequest(page) || !Array.isArray(msg.hints) || !msg.hints.length && !msg.diagnostics?.players) return;
  pending.frames.set(sender.frameId, { page, hints: msg.hints.slice(0, PAGE_VIDEO_LIMIT), id: sender.documentId || "", diagnostics: msg.diagnostics });
}

// Page metadata can point anywhere. Only the current origin may name
// a local destination. A secure page must not direct a check to plain HTTP.
function safeSuggestion(url, top, frame) {
  try {
    const target = new URL(url);
    const page = new URL(top);
    const source = new URL(frame);
    if (target.origin === page.origin && target.origin === source.origin) return true;
    if (target.protocol !== "https:" && [page, source].some(u => u.protocol === "https:")) return false;
    const host = target.hostname.toLowerCase().replace(/\.$/, "");
    if (host.startsWith("[")) return !/^\[(?:0*:|f[cd]|fe[89ab]|ff)/.test(host);
    return host.includes(".") && !/\.(?:localhost|local|internal|home|lan)$/.test(host) &&
      !/^(?:(?:0|10|127|22[4-9]|23\d|24\d|25[0-5])\.|169\.254\.|172\.(?:1[6-9]|2\d|3[01])\.|192\.168\.|100\.(?:6[4-9]|[7-9]\d|1[01]\d|12[0-7])\.)/.test(host);
  } catch { return false; }
}

// Validate every declared track before offering it. A selection is an
// index within this exact list, never an address from the UI.
function inlineChoices(hint, kind, dashFile, webm, url, page, frame) {
  const valid = value => {
    if (!value) return !dashFile && value === "";
    if (typeof value !== "string" || value.length > 8192 || playerAddress(value) !== value ||
        value === url || value === page || value === frame || flaticonRequest(value) || mediaPart(value, "") ||
        !safeSuggestion(value, page, frame) || new URL(value).origin !== new URL(url).origin) return false;
    const ext = extOf(value);
    return !dashFile || !hasRangeParams(value) && (genericMediaPath(ext) || (webm ? ext === "webm" : /^(?:m4a|mp4)$/.test(ext)));
  };
  if (kind !== "hls" && !dashFile) return hint.audio ? null : [];
  if (hint.audio && !valid(hint.audio)) return null;
  if (!Array.isArray(hint.audioChoices)) return [];
  if (hint.audioChoices.length > 16) return null;
  const choices = [];
  for (const t of hint.audioChoices) {
    if (!valid(t?.url) || typeof t.lang !== "string" || t.lang.length > 48 || choices.some(c => c.url === t.url)) continue;
    if (dashFile) {
      if (typeof t.role !== "string" || t.role.length > 64 || typeof t.codecs !== "string" ||
          t.codecs.length > 64 || !Number.isSafeInteger(t.bandwidth) || t.bandwidth < 0) continue;
      choices.push({ url: t.url, lang: t.lang, role: t.role, codecs: t.codecs, bandwidth: t.bandwidth });
    } else {
      const name = videoLabel(t.name, 80);
      choices.push({ url: t.url, lang: t.lang, name, isDefault: t.isDefault === true,
        role: hlsRole(name, typeof t.characteristics === "string" ? t.characteristics.slice(0, 256) : "") });
    }
  }
  return choices.length ? choices : null;
}

function countFrame(scan, data) {
  scan.frames++;
  const info = data.diagnostics || {};
  for (const field of ["players", "protected", "live", "blob", "waiting"]) {
    if (Number.isInteger(info[field])) scan[field] = (scan[field] || 0) + Math.max(0, Math.min(info[field], 64));
  }
  if (info.excluded === true) scan.excluded = true;
  if (info.dedicated === true) scan.dedicated = true;
}

async function pageSuggestions(tabId, scan, selection) {
  if (!Number.isInteger(tabId) || tabId < 0 || hintRequests.size >= 8) return [];
  const id = ++hintSequence;
  const frames = new Map();
  try {
    const tab = await api.tabs.get(tabId);
    const page = mediaAddress(tab?.url);
    if (scan) Object.assign(scan, { frames: 0, hidden: 0, restricted: !page || flaticonRequest(page) });
    if (!page || flaticonRequest(page)) return [];
    hintRequests.set(id, { tabId, frames });
    // tabs.sendMessage resolves with only one response. Children return
    // their own messages during the same bounded scan.
    const top = api.tabs.sendMessage(tabId, { type: "klippo-page-videos", previews: !!scan }, { frameId: 0 }).catch(() => null);
    Promise.resolve(api.tabs.sendMessage(tabId, { type: "klippo-frame-scan", id, previews: !!scan })).catch(() => {});
    const wait = new Promise(resolve => setTimeout(resolve, 100));
    const primary = await Promise.race([top, wait]);
    await wait;
    if (mediaAddress((await api.tabs.get(tabId))?.url) !== page) return [];
    if (primary?.page === page && Array.isArray(primary.hints)) frames.set(0, primary);
    const found = [], identities = new Set();
    let previewBudget = 192000, preferencesLoaded = false;
    if (scan) {
      scan.connected = frames.has(0);
      for (const data of frames.values()) countFrame(scan, data);
    }
    for (const [frameId, data] of [...frames].sort(([a], [b]) => a - b)) {
      for (const hint of data.hints.slice(0, PAGE_VIDEO_LIMIT)) {
        if (typeof hint?.url !== "string" || hint.url.length > 8192 || typeof hint.mime !== "string") continue;
        const url = playerAddress(hint.url);
        const kind = url && pageVideoKind(url, hint.mime);
        if (!kind || kind !== hint.kind || url === page || url === data.page || flaticonRequest(url) || found.some(i => i.url === url)) continue;
        if (!safeSuggestion(url, page, data.page)) {
          if (scan) scan.hidden++;
          continue;
        }
        const signature = signedIdentity(url);
        if (signature && identities.has(frameId + ":" + signature) || staleLink(tabId, mediaKey(url), frameId)) continue;
        const ext = extOf(url);
        const format = MEDIA_EXTS[ext] ? ext : MIME_EXTS[mediaMime(hint.mime)];
        const label = kind === "hls" ? "HLS" : smoothAddress(url, hint.mime) ? "Smooth Streaming" : kind === "dash" ? "DASH" : format?.toUpperCase() || "Video";
        const dashFile = kind === "file" && hint.dashFile === true;
        const webm = dashFile && (ext === "webm" || genericMediaPath(ext) && mediaMime(hint.mime) === "video/webm");
        if (dashFile && ((!/^(?:mp4|m4v|webm)$/.test(ext) && !genericMediaPath(ext)) || hasRangeParams(url) || hint.fullBytes)) continue;
        const choices = inlineChoices(hint, kind, dashFile, webm, url, page, data.page);
        if (!choices) continue;
        if (choices.length > 1 && !preferencesLoaded) {
          await loadAudioPreferences(tabId);
          if (mediaAddress((await api.tabs.get(tabId))?.url) !== page) return [];
          preferencesLoaded = true;
        }
        const preferred = choices.length && (dashFile ? chooseDashAudio : preferredAudio)(choices, audioLanguages(tabId));
        const identity = (frameId ? "frame:" + frameId + ":" + data.id + ":" : "page:") + url + (dashFile ? webm ? "\ndash-webm" : "\ndash" : "");
        const whole = kind === "file" && Number.isSafeInteger(hint.fullBytes) && hint.fullBytes > 0;
        // This key is confined to the extension popup. Re-scanning before
        // each Check invalidates even a change to a non-default language.
        const key = choices.length ? identity + "\n" + JSON.stringify(choices) :
          hint.audio ? identity + "\n" + hint.audio : whole ? identity + "\n" + hint.fullBytes : identity;
        const manual = selection?.key === key && selection.audioId != null;
        const selected = manual ? choices.find((t, i) => "inline-" + i === selection.audioId) : preferred;
        if (manual && !selected) continue;
        const audio = selected ? selected.url : hint.audio;
        const verified = choices.length && media.get(tabId)?.find(m => m.key === mediaKey(url) && m.checkedPage === page && m.checkedChoice);
        const tracks = choices.length > 1 && choices.map((t, i) => ({
          id: "inline-" + i, label: audioLabel(t, i), selected: t === selected, checked: !!verified && (verified.audioUrl || "") === t.url,
        }));
        const info = videoInfo(hint);
        if (info.preview?.length > previewBudget) delete info.preview;
        if (info.preview) previewBudget -= info.preview.length;
        if (signature) identities.add(frameId + ":" + signature);
        found.push({ key, url, kind, page, frameId, framePage: data.page, hint: true, ...info,
          ...(tracks && { tracks }), ...(audio && { audio }),
          ...(dashFile && { dashFile, webm }), ...(whole && { fullBytes: hint.fullBytes }),
          text: label + (info.height ? " · " + info.height + "p" : "") + (audio ? " · Video + audio" : "") + (frameId ? " · Embedded player" : " · From page"),
          note: audio ? "Check both tracks before downloading." : "Listed by this page. Check it before downloading." });
        if (found.length >= PAGE_VIDEO_LIMIT) return found;
      }
    }
    return found;
  } catch {
    return [];
  } finally {
    hintRequests.delete(id);
  }
}

function legacyMovie(head) {
  return ["free", "wide", "skip", "uuid", "moov", "mdat"].includes(String.fromCharCode(...head.subarray(4, 8)));
}

// A Check is a whole-resource request. A range is useful only if it
// describes that same whole resource, including a separately selected track.
function checkedResponse(resp, url) {
  const { status, headers } = resp;
  const fail = error => ({ ok: false, error });
  if (status === 401) return fail("Sign in on the site and play the video. Check does not send login cookies.");
  if (status === 403 || status === 410) return fail(status + " · This link may have expired or require permission. Reload the page and play the video again.");
  if (status === 404) return fail("404 · Video not found. Reload the page to get a fresh link.");
  if (status === 429) {
    const value = headers.get("retry-after") || "";
    const seconds = /^\d+$/.test(value) ? Number(value) : Math.ceil((Date.parse(value) - Date.now()) / 1000);
    const wait = seconds > 0 && seconds <= 86400 ? " in " + seconds + (seconds === 1 ? " second" : " seconds") : " later";
    return fail("429 · Too many requests. Try again" + wait + ".");
  }
  if (status >= 500) return fail(status + " · The video server is having trouble. Try again later.");
  if (status !== 200 && status !== 206) return fail("The server did not return a video (HTTP " + status + "). Reload the page and try again.");
  const range = headers.get("content-range");
  const length = headers.get("content-length");
  const bytes = responseSize(status, range, length, headers.get("content-encoding"), hasRangeParams(url));
  if (status === 206 || range !== null && range !== undefined) {
    const whole = /^bytes\s+0-(\d+)\/(\d+)\s*$/i.exec(range || "");
    if (!bytes || !whole || Number(whole[1]) + 1 !== bytes || length != null && !/^\d+$/.test(length)) {
      return fail("Only part of the video was returned. Play it on the page and try the player’s download menu.");
    }
  }
  const mime = mediaMime(headers.get("content-type"));
  if (mime === "text/html" || mime === "application/xhtml+xml") return fail("A web page was returned. Sign in if needed, then play the video on the site.");
  if (notMedia(mime)) return fail("The site returned a message instead of media. Refresh the page and try again.");
  if (mediaPart(url, mime)) return fail("This is a stream segment. Play the video and choose the full stream.");
  return { ok: true, bytes, mime };
}

// A video MIME type alone is not evidence of a file. For a large MP4
// with its index at the end, look for an actual media box in the prefix.
function videoContainer(head, size, details) {
  if (details?.segment || details?.hasVideo === false || head.length < 16) return false;
  if (details?.hasVideo) return true;
  const data = new DataView(head.buffer, head.byteOffset, head.length);
  const tag = offset => String.fromCharCode(...head.subarray(offset, offset + 4));
  if (tag(4) === "ftyp" || legacyMovie(head)) {
    for (let i = 0, n = 0; i + 8 <= head.length && n < 32; n++) {
      let length = data.getUint32(i);
      const type = tag(i + 4), header = length === 1 ? 16 : 8;
      if (length === 1) {
        if (i + 16 > head.length) return false;
        length = data.getUint32(i + 8) * 4294967296 + data.getUint32(i + 12);
      }
      if (!length && type === "mdat") length = (size || head.length) - i;
      if (!Number.isSafeInteger(length) || length < header || size && i + length > size) return false;
      if (type === "mdat") return length > header && i + header < head.length && i + length > head.length;
      if (!["ftyp", "wide", "skip", "free", "uuid", "moov"].includes(type)) return false;
      i += length;
    }
    return false;
  }
  const prefix = new TextDecoder("latin1").decode(head.subarray(0, 65536));
  if (tag(0) === "RIFF") return tag(8) === "AVI " && tag(12) === "LIST" && /strh[\s\S]{4}vids/.test(prefix);
  if (tag(0) === "OggS") return head[4] === 0 && /theora|video\x00|OVP80/.test(prefix);
  if (tag(0) === "FLV\x01") return !!(head[4] & 1) && !(head[4] & ~5) && data.getUint32(5) === 9 && data.getUint32(9) === 0;
  if (data.getUint32(0) === 0x3026b275 && data.getUint32(4) === 0x8e66cf11) {
    return head.some((v, i) => v === 0xc0 && i + 8 <= head.length && data.getUint32(i) === 0xc0ef19bc && data.getUint32(i + 4) === 0x4d5bcf11);
  }
  return data.getUint32(0) === 0x1ba && /\x00\x00\x01[\xe0-\xef]/.test(prefix) && prefix.includes("\x00\x00\x01\xb3");
}

async function headOfResponse(resp, expectedBytes) {
  const limit = globalThis.KlippoMediaHead?.HEAD_BYTES || 65536;
  if (!resp.body) return null;
  const reader = resp.body.getReader();
  let bytes = new Uint8Array(limit);
  let size = 0;
  try {
    while (size < bytes.length) {
      const { value, done } = await reader.read();
      if (done) break;
      let used = 0;
      while (used < value.byteLength && size < bytes.length) {
        const take = Math.min(value.byteLength - used, bytes.length - size);
        bytes.set(value.subarray(used, used + take), size);
        size += take;
        used += take;
        if (size === limit && legacyMovie(bytes)) {
          // Follow a leading padding block in the same bounded response.
          // Avoid a second GET on a one-use address.
          const expanded = new Uint8Array(4 * 1024 * 1024);
          expanded.set(bytes);
          bytes = expanded;
        }
      }
    }
    if (expectedBytes && (size > expectedBytes || size < Math.min(expectedBytes, bytes.length))) return null;
    // EOF before the read limit gives an exact bound even without
    // Content-Length. A box extending past that bound is truncated.
    return { head: bytes.subarray(0, size), extent: expectedBytes || (size < bytes.length ? size : null) };
  } finally {
    reader.cancel().catch(() => {});
  }
}

// Only paired media playlists may be joined. Reject nested masters,
// previews and keys before storing either half of an inline suggestion.
function inlineTrack(text) {
  if (playlistSignature(text) !== "hls" || !/^#EXTINF:/m.test(text) ||
      /^[ \t]*#EXT-X-(?:(?:SESSION-)?KEY:|STREAM-INF:|I-FRAMES-ONLY|IMAGES-ONLY|DEFINE:)/m.test(text)) return "";
  return /^#EXT-X-(?:ENDLIST|PLAYLIST-TYPE:VOD)\s*$/m.test(text) ? "finished" : "live";
}

// One explicit Check makes one bounded request per listed track without
// cookies, redirects, credential replay or an automatic download.
async function checkPageVideo(msg, sender) {
  await restored;
  const { tabId, key } = msg;
  const expired = { ok: false, error: "The page changed. Reopen Klippo to check its videos." };
  const unavailable = { ok: false, error: "No complete video was found at this link. Play it on the page and try again." };
  const badAudio = { ok: false, error: "The audio is missing, protected or does not match the video. Try a different audio track." };
  if (sender.tab || typeof key !== "string") return expired;
  const hint = (await pageSuggestions(tabId, null, msg)).find(i => i.key === key && i.page === msg.page);
  if (!hint) return expired;
  const current = async () => (await pageSuggestions(tabId, null, msg)).some(i =>
    i.key === key && i.page === msg.page && i.framePage === hint.framePage && i.audio === hint.audio);
  const existing = () => {
    const old = media.get(tabId)?.find(m => m.key === mediaKey(hint.url));
    if (old?.checkedChoice && old.checkedPage === hint.page && hint.tracks && !old.encrypted &&
        (old.audioUrl || "") !== (hint.audio || "")) return false;
    return visibleItems(tabId).some(i => [i.url, i.masterUrl, i.requestUrl].includes(hint.url));
  };
  const result = () => ({ ok: true, items: visibleItems(tabId) });
  if (existing()) return result();
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), 15000);
  try {
    const check = url => fetch(url, { credentials: "omit", redirect: "error", referrerPolicy: "no-referrer", signal: controller.signal });
    const response = await check(hint.url);
    const checked = checkedResponse(response, hint.url);
    if (!checked.ok) return checked;
    const { mime, bytes: size } = checked;
    const url = mediaKey(hint.url);
    const entry = { key: url, url, frames: [hint.frameId], time: Date.now(), referer: hint.framePage, checkedPage: hint.page, name: "",
      ...(hint.title && { videoTitle: hint.title }), ...(hint.height && { qualityHint: hint.height + "p" }), ...(hint.tracks && { checkedChoice: true }) };
    const stream = manifestKind(hint.url, mime);
    if (stream || hint.kind !== "file") {
      const text = await manifestText(response, () => !controller.signal.aborted, size);
      const kind = playlistSignature(text);
      if (!kind) return unavailable;
      if (hint.fullBytes || hint.dashFile) return unavailable;
      if (hint.tracks && !inlineTrack(text)) return unavailable;
      if (hint.audio) {
        const state = inlineTrack(text);
        if (!state) return unavailable;
        if (!await current()) return expired;
        const second = await check(hint.audio);
        const audio = checkedResponse(second, hint.audio);
        if (!audio.ok) return audio;
        const track = await manifestText(second, () => !controller.signal.aborted, audio.bytes);
        if (inlineTrack(track) !== state) return badAudio;
        entry.audioUrl = mediaKey(hint.audio);
        if (!entry.audioUrl || entry.audioUrl === url) return unavailable;
        if (!await current()) return expired;
        if (existing()) return result();
        const cached = media.get(tabId)?.find(i => i.key === entry.audioUrl);
        if (cached && (cached.encrypted || cached.kind !== "hls" || !cached.audioOnly)) return unavailable;
        if (!cached) await usePlaylist(tabId, { ...entry, key: entry.audioUrl, url: entry.audioUrl, audioUrl: "",
          kind, mime: manifestMime(kind), hidden: true, audioOnly: true }, track.trimStart(), entry.audioUrl);
        entry.inlineAudio = true;
      }
      if (!await current()) return expired;
      if (!existing()) {
        if (hint.tracks && !hint.audio) {
          const prior = media.get(tabId)?.find(m => m.key === url && m.checkedChoice);
          if (prior) { delete prior.audioUrl; delete prior.inlineAudio; }
          entry.withAudio = true;
        }
        await usePlaylist(tabId, { ...entry, kind, mime: manifestMime(kind) }, text.trimStart(), url);
      }
    } else {
      const known = /^video\//.test(mime);
      if (!known && !OCTET_MIMES.has(mime)) return unavailable;
      const sample = await headOfResponse(response, size);
      if (!sample?.head.length) return unavailable;
      const { head, extent } = sample;
      const details = await globalThis.KlippoMediaHead?.mediaHeadDetails(head, async () => null, extent, !!hint.dashFile);
      if (!videoContainer(head, extent, details)) {
        const prefix = new TextDecoder().decode(head.subarray(0, 256)).trimStart();
        if (/^(?:<|(?:please )?(?:sign|log)[ -]?in\b)/i.test(prefix)) {
          return { ok: false, error: "The site returned a page or sign-in prompt. Sign in and play the video on the site." };
        }
        if (/\b(?:expired|no longer active|access denied|forbidden)\b/i.test(prefix)) {
          return { ok: false, error: "This link may have expired. Refresh the page and play the video again." };
        }
        return unavailable;
      }
      if (details?.height) entry.quality = details.height + "p";
      if (details?.duration) entry.duration = details.duration;
      if (details?.videoCodec) entry.codec = details.videoCodec;
      if (hint.dashFile) {
        if (!size || !details?.hasVideo || details.encrypted || details.hasAudio == null) return unavailable;
        const webm = head[0] === 0x1a;
        if (webm !== hint.webm) return unavailable;
        entry.noAudio = !details.hasAudio && !hint.audio;
        entry.withAudio = !!details.hasAudio;
        if (hint.audio && !details.hasAudio) {
          if (!await current()) return expired;
          const second = await check(hint.audio);
          const audio = checkedResponse(second, hint.audio);
          if (!audio.ok) return audio;
          const bytes = audio.bytes;
          if (!bytes) return badAudio;
          const sound = (await headOfResponse(second, bytes))?.head;
          if (!sound?.length || (sound[0] === 0x1a) !== webm) return unavailable;
          const info = await globalThis.KlippoMediaHead?.mediaHeadDetails(sound, async () => null, bytes, true);
          if (!info?.hasAudio || info.encrypted || info.hasVideo !== false ||
              details.duration && info.duration && Math.abs(details.duration - info.duration) > 1) return badAudio;
          entry.audioUrl = mediaKey(hint.audio);
          if (!entry.audioUrl || entry.audioUrl === url || !await current()) return expired;
          if (existing()) return result();
          const cached = media.get(tabId)?.find(i => i.key === entry.audioUrl);
          if (cached && (cached.encrypted || cached.kind !== "file" || !isAudioFile(cached) ||
              cached.size && cached.size !== bytes)) return unavailable;
          await addMedia(tabId, { key: entry.audioUrl, url: entry.audioUrl, kind: "file", mime: webm ? "audio/webm" : "audio/mp4",
            time: entry.time, frames: entry.frames, referer: entry.referer, size: bytes, duration: info.duration,
            hasVideo: false, hasAudio: true, audioOnly: true, hidden: !cached }, true);
          entry.inlineAudio = true;
        }
      }
      if (hint.fullBytes && (hint.fullBytes !== size || details?.hasVideo !== true || details.encrypted)) return unavailable;
      if (!await current()) return expired;
      if (!existing()) await addMedia(tabId, { ...entry, kind: "file", size, mime: known ? mime : hint.webm ? "video/webm" : MEDIA_EXTS[extOf(url)] || "video/mp4",
        encrypted: !!details?.encrypted, hasVideo: details?.hasVideo, hasAudio: details?.hasAudio }, true);
    }
    return result();
  } catch {
    return { ok: false, error: controller.signal.aborted ? "Video check timed out. Try again after playback starts." :
      "The video could not be reached. Check your connection or play it on the site if it requires a redirect." };
  } finally {
    clearTimeout(timer);
    controller.abort();
  }
}

// Expand a multivariant HLS playlist in declaration order. Decode percent
// escapes once, preserving literal '+' in query values and signed paths.
function hlsVariants(lines, base) {
  if (!lines.some(l => l.includes("{$") || l.startsWith("#EXT-X-DEFINE:"))) return lines;
  const definitions = new Map();
  const raw = new URL(base).search.slice(1).split("&");
  let remaining = 8 * 1024 * 1024;
  function expand(line) {
    let length = line.length;
    const result = line.replace(/\{\$([A-Za-z0-9_-]+)\}/g, (ref, name) => {
      const value = definitions.get(name);
      if (value == null || (length += value.length - ref.length) > 16384) throw Error();
      return value;
    });
    if (result.includes("{$") || (remaining -= result.length) < 0) throw Error();
    return result;
  }
  return lines.map(line => {
    if (line.startsWith("#EXT-X-DEFINE:")) {
      const attrs = line.slice(14);
      const name = attr(attrs, "NAME");
      const query = attr(attrs, "QUERYPARAM");
      const key = name || query;
      if (!/^[A-Za-z0-9_-]{1,256}$/.test(key) || name && query || attr(attrs, "IMPORT") ||
          definitions.has(key) || definitions.size >= 128) throw Error();
      let value;
      if (query) {
        const pair = raw.find(p => p.includes("=") && decodeURIComponent(p.slice(0, p.indexOf("="))) === query);
        if (!pair) throw Error();
        value = decodeURIComponent(pair.slice(pair.indexOf("=") + 1));
      } else {
        if (!/(?:^|,)\s*VALUE=/.test(attrs)) throw Error();
        value = expand(attr(attrs, "VALUE"));
      }
      if (value.length > 8192 || /["\x00-\x1f]/.test(value)) throw Error();
      definitions.set(key, value);
      return "";
    }
    return !line.startsWith("#") || /^#EXT-X-(?:MEDIA|STREAM-INF|SESSION-KEY):/.test(line) ? expand(line) : line;
  });
}

// Only the desktop parses the media template and codec initialization.
// Normalize safe display fields to reuse the quality and audio picker.
function smoothManifest(text) {
  const root = /<(?:\w+:)?SmoothStreamingMedia\b([^>]*)>/.exec(text);
  if (!root || /<!DOCTYPE|<!ENTITY/i.test(text)) return "";
  const live = /^(true|1)$/i.test(xmlAttr(root[1], "IsLive"));
  const scale = Number(xmlAttr(root[1], "TimeScale") || 10000000);
  const seconds = Number(xmlAttr(root[1], "Duration")) / scale;
  const protection = /<(?:\w+:)?(?:Protection(?:Header)?|ContentProtection)\b/.test(text);
  const out = ['<MPD type="' + (live ? "dynamic" : "static") + '" mediaPresentationDuration="PT' +
    (Number.isFinite(seconds) && seconds > 0 ? seconds : 0) + 'S"><Period>'];
  if (protection) out.push("<ContentProtection/>");
  let video = 0, audio = 0, hasAudio = false;
  for (const stream of text.matchAll(/<(?:\w+:)?StreamIndex\b([^>]*)>([\s\S]*?)<\/(?:\w+:)?StreamIndex>/g)) {
    const type = xmlAttr(stream[1], "Type");
    if (!["video", "audio"].includes(type)) continue;
    const sound = type === "audio";
    hasAudio ||= sound;
    const lang = xmlAttr(stream[1], "Language");
    if (!/<(?:\w+:)?c\b/.test(stream[2])) continue;
    out.push('<AdaptationSet mimeType="' + type + '/mp4" lang="' + (/^[\w-]{1,48}$/.test(lang) ? lang : "") + '"><SegmentTemplate/>');
    for (const quality of stream[2].matchAll(/<(?:\w+:)?QualityLevel\b([^>]*)>/g)) {
      const field = name => xmlAttr(quality[1], name) || xmlAttr(stream[1], name);
      const codec = field("FourCC"), bandwidth = Number(field("Bitrate"));
      const height = Number(field("MaxHeight")), width = Number(field("MaxWidth"));
      if (sound ? !/^(?:AAC|AACL|AACP|MP4A)?$/i.test(codec) : !/^(?:H264|AVC1|DAVC|X264)$/i.test(codec) ||
          !(width > 0 && width <= 16384 && height > 0 && height <= 16384)) continue;
      if (!Number.isSafeInteger(bandwidth) || bandwidth <= 0 || audio + video >= 128) continue;
      if (sound) audio++; else video++;
      out.push('<Representation codecs="' + (sound ? "mp4a.40.2" : "avc1") + '" bandwidth="' + bandwidth + '"' +
        (sound ? "" : ' width="' + width + '" height="' + height + '"') + '/>');
    }
    out.push("</AdaptationSet>");
  }
  if (!protection && (!video || hasAudio && !audio)) return "";
  return out.join("") + "</Period></MPD>";
}

// Parse each period independently. Its representations are alternatives for
// that interval only. Reusing the first duration would truncate the estimate.
function dashPeriods(text, attrs) {
  const starts = Array.from(text.matchAll(/<(?:\w+:)?Period\b([^>]*)>/g));
  if (starts.length > 256) return [];
  const total = isoSeconds(xmlAttr(attrs, "mediaPresentationDuration"));
  if (!starts.length) return [{ text, seconds: total }];
  let cursor = 0;
  let ended = false;
  return starts.map((m, i) => {
    const next = starts[i + 1];
    const at = xmlAttr(m[1], "start");
    const start = at ? isoSeconds(at) : cursor;
    const end = next ? isoSeconds(xmlAttr(next[1], "start")) : total;
    const seconds = isoSeconds(xmlAttr(m[1], "duration")) || Math.max(0, end - start);
    const invalidBoundary = i > 0 && (!ended || Math.abs(start - cursor) > 0.001);
    ended = seconds > 0;
    cursor = start + seconds;
    return { text: text.slice(m.index, next?.index), seconds, invalidBoundary };
  });
}

// Match the downloader's continuity checks. A quality or language only
// available for the opening period must not be offered for the whole movie.
function commonDashTracks(periods) {
  const signature = r => JSON.stringify([r.mime, r.height, r.width, r.lang, r.role, r.view, r.codecs.split(".")[0].toLowerCase(), r.fps, r.transfer]);
  const tracks = periods.map(p => {
    const best = new Map();
    for (const r of dashRepresentations(p.text)) {
      const key = signature(r);
      if (!best.has(key) || best.get(key).bandwidth < r.bandwidth) best.set(key, r);
    }
    return best;
  });
  if (tracks.length === 1) return [...tracks[0].values()];
  const total = periods.reduce((n, p) => n + p.seconds, 0);
  const result = [];
  for (const [key, rep] of tracks[0]) {
    if (!tracks.every(t => t.has(key))) continue;
    const known = tracks.every((t, i) => t.get(key).bandwidth && periods[i].seconds);
    const bits = tracks.reduce((n, t, i) => n + t.get(key).bandwidth * periods[i].seconds, 0);
    result.push({ ...rep, bandwidth: known ? Math.round(bits / total) : 0 });
  }
  if (tracks.some(t => [...t.values()].some(r => r.mime.startsWith("audio/"))) &&
      !result.some(r => r.mime.startsWith("audio/"))) return [];
  return result;
}

function dashField(text) {
  // Match the XML decoder and display limit used in the desktop picker.
  const decoded = (text || "").replace(/&quot;/g, '"').replace(/&apos;/g, "'")
    .replace(/&lt;/g, "<").replace(/&gt;/g, ">").replace(/&amp;/g, "&");
  return Array.from(decoded.trim().replace(/[\x00-\x1f\x7f-\x9f]/g, "")).slice(0, 96).join("");
}

// Keep the selector stable across signed URLs, reordered representations
// and period-specific IDs. Match the units and codec family in dash.rs.
function frameMilli(value) {
  const m = /^(\d{1,9}(?:\.\d{1,6})?)(?:\/([1-9]\d{0,8}))?$/.exec(value || "");
  const fps = m && Number(m[1]) / Number(m[2] || 1);
  return fps > 0 && fps <= 1000 ? Math.round(fps * 1000) : 0;
}

function dashEncoding(r) {
  const codec = r.codecs.split(/[.,]/, 1)[0].trim().toLowerCase();
  return [r.width, r.height, /^[a-z0-9_-]{1,16}$/.test(codec) ? codec : "any", r.fps, r.transfer].join("-");
}

function dashTransfer(text) {
  for (const m of text.matchAll(/<(?:\w+:)?(?:EssentialProperty|SupplementalProperty)\b([^>]*)>/g)) {
    if (xmlAttr(m[1], "schemeIdUri").toLowerCase() === "urn:mpeg:mpegb:cicp:transfercharacteristics") {
      const value = xmlAttr(m[1], "value");
      if (/^(?:1|16|18)$/.test(value)) return Number(value);
    }
  }
  return 0;
}

function videoRange(codecs, transfer) {
  if (/(?:^|,)\s*(?:dvh1|dvhe|dva1|dvav|dav1)(?:\.|,|$)/i.test(codecs)) return "Dolby Vision";
  return ({ 1: "SDR", 16: "HDR (PQ)", 18: "HDR (HLG)" })[transfer] || "";
}

// Match the desktop parser on sparse MPDs. Codec evidence cannot turn
// a caption, mixed video stream or image adaptation into an audio track.
function dashTrackMime(get, component) {
  const mime = get("mimeType").toLowerCase();
  if (mime && !/^application\/(?:mp4|webm)$/.test(mime)) return mime;
  const codec = get("codecs").trim().toLowerCase();
  const kind = (get("contentType") || component).trim().toLowerCase();
  const family = mime === "application/webm" || !mime && /^(opus|vorbis)$/.test(codec) ? "webm" : "mp4";
  if (kind === "audio" || kind === "video") return kind + "/" + family;
  if (kind === "image" || kind === "text") return kind + "/unknown";
  if (!kind && !Number(get("audioSamplingRate")) && !codec.includes(",") &&
      /^(?:avc[13]|hvc1|hev1|dvh1|dvhe|dva1|dvav|dav1|av01|vp0?[89]|vvc1|vvi1|mp4v)(?:\.|$)/.test(codec)) {
    return "video/" + (!mime && /^vp0?[89](?:\.|$)/.test(codec) ? "webm" : family);
  }
  if (!kind && !Number(get("height")) && !codec.includes(",") &&
      (/^(mp4a|ac-3|ec-3|ac-4|opus|vorbis|flac|alac)(?:\.|$)/.test(codec) ||
       !codec && Number(get("audioSamplingRate")) > 0)) return "audio/" + family;
  return mime;
}

function dashPreview(text) {
  return /<(?:\w+:)?(?:EssentialProperty|SupplementalProperty)\b[^>]*\sschemeIdUri\s*=\s*["']https?:\/\/dashif\.org\/guidelines\/(?:trickmode|thumbnail_tile)\/?["']/i.test(text);
}

function dashRepresentations(text) {
  const reps = [];
  for (const set of text.matchAll(/<(?:\w+:)?AdaptationSet\b([^>]*)>([\s\S]*?)<\/(?:\w+:)?AdaptationSet>/g)) {
    const setAttrs = set[1];
    const content = set[2];
    const entries = /<(?:\w+:)?Representation\b([^>]*?)(?:\/>|>([\s\S]*?)<\/(?:\w+:)?Representation>)/g;
    const shared = content.replace(entries, "");
    if (dashPreview(shared)) continue;
    const components = new Set();
    for (const m of shared.matchAll(/<(?:\w+:)?ContentComponent\b([^>]*)>/g)) {
      const kind = xmlAttr(m[1], "contentType");
      if (kind) components.add(kind);
    }
    const transfer = dashTransfer(shared);
    const component = components.size > 1 ? "mixed" : [...components][0] || "";
    const role = /<(?:\w+:)?Role\b([^>]*)>/.exec(shared);
    const point = /<(?:\w+:)?Viewpoint\b([^>]*)>/.exec(shared);
    const view = dashField(xmlAttr(point?.[1], "value"));
    const label = dashField(/<(?:\w+:)?Label\b[^>]*>\s*([^<]{1,512})<\//.exec(shared)?.[1]);
    for (const rep of content.matchAll(entries)) {
      if (rep[2] && dashPreview(rep[2])) continue;
      const get = (k) => xmlAttr(rep[1], k) || xmlAttr(setAttrs, k);
      const mime = dashTrackMime(get, component);
      if (mime.startsWith("image/")) continue;
      const camera = mime.startsWith("video/") || (!mime || mime === "application/mp4" || mime === "application/webm") && Number(get("height")) > 0;
      reps.push({
        mime,
        inferredVideo: camera && !Number(get("height")) && !/^video\//i.test(get("mimeType")) &&
          get("contentType") !== "video" && component !== "video",
        fps: camera ? frameMilli(get("frameRate")) : 0,
        transfer: camera ? dashTransfer(rep[2] || "") || transfer : 0,
        inferredAudio: mime.startsWith("audio/") && !/^audio\//i.test(get("mimeType")) && get("contentType") !== "audio",
        view: camera && view ? "v:" + view : camera && label ? "l:" + label : "",
        angle: camera ? label || (view ? "Camera " + view : "") : "",
        width: Number(get("width")) || 0,
        height: camera ? Number(get("height")) || 0 : 0,
        bandwidth: Number(get("bandwidth")) || 0,
        codecs: get("codecs"),
        lang: get("lang"),
        role: xmlAttr(role?.[1], "value").toLowerCase(),
      });
    }
  }
  return reps;
}

// A page can invent a DOM event. It cannot invent a media response in
// webRequest. Keep at most 32 recent candidates per tab, without headers.
// Observing the signature must never request the file a second time.
const binaryResponses = new Map();
function noteBinaryResponse(details) {
  const { frameId, tabId, documentId, statusCode, method, type } = details;
  if (tabId < 0 || !(frameId >= 0) || method !== "GET" || type !== "xmlhttprequest" ||
      ![200, 206].includes(statusCode)) return;
  const h = headerMap(details.responseHeaders);
  const address = playerAddress(details.url);
  const ext = extOf(address);
  if (!address || address.length > 8192 || !genericMediaPath(ext) && ext !== "m2ts" ||
      flaticonRequest(address) ||
      !OCTET_MIMES.has(mediaMime(h["content-type"])) || attachmentDisposition(h["content-disposition"]) ||
      hasRangeParams(address) || statusCode === 206 && !/^bytes 0-/i.test(h["content-range"] || "")) return;
  const size = responseSize(statusCode, h["content-range"], h["content-length"], h["content-encoding"], false);
  if (statusCode === 206 && !size || size && size < MIN_FILE_SIZE) return;
  if (!binaryResponses.has(tabId)) binaryResponses.set(tabId, new Map());
  const candidates = binaryResponses.get(tabId);
  const key = frameId + ":" + address;
  const now = Date.now();
  for (const [id, entry] of candidates) if (now - entry.time > 30000) candidates.delete(id);
  candidates.delete(key);
  candidates.set(key, { size, documentId, partial: statusCode === 206, time: now });
  while (candidates.size > 32) candidates.delete(candidates.keys().next().value);
}

async function acceptVideoSignature(msg, sender) {
  const tabId = sender.tab?.id, frame = sender.frameId;
  if (!Number.isInteger(frame) || !VERIFIED_VIDEO_TYPES.has(msg.mime) ||
      typeof msg.url !== "string" || msg.url.length > 8192) return { ok: false };
  await restored;
  const entries = binaryResponses.get(tabId);
  const key = frame + ":" + msg.url;
  const match = entries?.get(key);
  if (!match || Date.now() - match.time > 30000 ||
      match.documentId && match.documentId !== sender.documentId ||
      msg.mime === "video/mp2t" && (match.partial || !match.size || match.size % 188) ||
      msg.mime === "video/vnd.dlna.mpeg-tts" && (match.partial || !match.size || match.size % 192) ||
      msg.mime === "video/x-ms-wmv" && (match.partial || !match.size) ||
      segmentFiles.get(tabId)?.has(withoutQuery(msg.url))) return { ok: false };
  entries.delete(key);
  if (entries.size === 0) binaryResponses.delete(tabId);
  if (media.get(tabId)?.some(i => i.key === msg.url && i.kind !== "file")) return { ok: false };
  await addMedia(tabId, {
    key: msg.url, url: msg.url, kind: "file", mime: msg.mime, size: match.size,
    frames: [frame], referer: mediaAddress(sender.url), time: match.time, hasVideo: true,
    binary: true,
  }, true);
  return { ok: true };
}
