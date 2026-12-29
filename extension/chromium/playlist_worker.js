// Prefer the small playlist the player received. A pending entry contains
// only request identity, never a response, request headers or credentials.
const pendingPlaylists = new Map();
const originalReads = new WeakSet();
const runningReads = new WeakMap();

function forgetPlaylists(tabId) {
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
  if (inspected.get(tabId)?.has(key) || pendingPlaylists.get(tabId)?.has(key)) return;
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
  if (record && (record.frameId !== frameId || (record.documentId && sender.documentId && record.documentId !== sender.documentId))) return { ok: false };
  if (!record && msg.observed !== true) return { ok: false };
  const entry = media.get(tabId)?.find(m => m.key === key);
  if (entry && (entry.kind !== kind || entry.encrypted || entry.unsupported)) return { ok: false };
  const request = msg.observed && typeof msg.request === "string" && msg.request.length <= 8192 && playerAddress(msg.request);
  if (request && request !== url && !record) return { ok: false };
  // A live URL can acquire an end tag or a key system during playback.
  // Ignore routine refreshes so segment tracking remains bounded.
  if (originalReads.has(entry)) {
    if (kind !== "hls" || !entry.live ||
        !(msg.text.includes("#EXT-X-ENDLIST") || msg.text.includes("METHOD=SAMPLE-AES"))) return { ok: true };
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
  await addMedia(tabId, item, true);
  const entry = media.get(tabId)?.find(m => m.key === key);
  if (!entry || originalReads.has(entry)) return;
  originalReads.add(entry);
  runningReads.get(entry)?.abort();
  tabSet(inspected, tabId).add(key);
  const current = () => media.get(tabId)?.includes(entry);
  const source = { entry, text, base, current };
  if (entry.kind === "hls") await inspectPlaylist(tabId, key, source);
  if (entry.kind === "dash") await inspectManifest(tabId, key, source);
}

// The toolbar can ask the current top frame for suggestions. A page cannot
// initiate this action or provide arbitrary request headers to the worker.
async function pageSuggestions(tabId) {
  if (!Number.isInteger(tabId) || tabId < 0) return [];
  try {
    const tab = await api.tabs.get(tabId);
    const page = mediaAddress(tab?.url);
    if (!page || flaticonRequest(page)) return [];
    const data = await api.tabs.sendMessage(tabId, { type: "klippo-page-videos" }, { frameId: 0 });
    if (!data || data.page !== page || !Array.isArray(data.hints)) return [];
    const found = [];
    for (const hint of data.hints.slice(0, 8)) {
      if (typeof hint?.url !== "string" || hint.url.length > 8192 || typeof hint.mime !== "string") continue;
      const url = playerAddress(hint.url);
      const kind = url && pageVideoKind(url, hint.mime);
      if (!kind || kind !== hint.kind || url === page || flaticonRequest(url) || found.some(i => i.url === url)) continue;
      const label = kind === "hls" ? "HLS" : kind === "dash" ? "DASH" : extOf(url).toUpperCase() || "Video";
      found.push({ key: "page:" + url, url, kind, page, hint: true, text: label + " · From page",
        note: "Listed by this page. Check it before downloading." });
    }
    return found;
  } catch {
    return []; // Restricted page or the extension was just reloaded.
  }
}

async function headOfResponse(resp) {
  const limit = globalThis.KlippoMediaHead?.HEAD_BYTES || 65536;
  if (!resp.body) return null;
  const reader = resp.body.getReader();
  const bytes = new Uint8Array(limit);
  let size = 0;
  try {
    while (size < limit) {
      const { value, done } = await reader.read();
      if (done) break;
      const take = Math.min(value.byteLength, limit - size);
      bytes.set(value.subarray(0, take), size);
      size += take;
    }
    return bytes.subarray(0, size);
  } finally {
    reader.cancel().catch(() => {});
  }
}

// One explicit Check, one bounded request without cookies. No automatic
// downloads, credential replay, or calls to page-specified redirect targets.
async function checkPageVideo(msg, sender) {
  const { tabId, key } = msg;
  const expired = { ok: false, error: "The page changed. Reopen Klippo to check its videos." };
  const unavailable = { ok: false, error: "Could not confirm this video. Play it on the page and try again." };
  if (sender.tab || typeof key !== "string") return expired;
  const hint = (await pageSuggestions(tabId)).find(i => i.key === key && i.page === msg.page);
  if (!hint) return expired;
  const current = async () => (await pageSuggestions(tabId)).some(i => i.key === key && i.page === msg.page);
  const existing = () => visibleItems(tabId).some(i => [i.url, i.masterUrl, i.requestUrl].includes(hint.url));
  const result = () => ({ ok: true, items: visibleItems(tabId) });
  if (existing()) return result();
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), 15000);
  try {
    const response = await fetch(hint.url, { credentials: "omit", redirect: "error", referrerPolicy: "no-referrer", signal: controller.signal });
    const mime = mediaMime(response.headers.get("content-type"));
    if (response.status !== 200 || notMedia(mime) || mediaPart(hint.url, mime)) return unavailable;
    const url = mediaKey(hint.url);
    const entry = { key: url, url, frames: [0], time: Date.now(), referer: hint.page, name: "" };
    const stream = manifestKind(hint.url, mime);
    if (stream || hint.kind !== "file") {
      const text = await manifestText(response, () => !controller.signal.aborted);
      const kind = playlistSignature(text);
      if (!kind) return unavailable;
      if (!await current()) return expired;
      if (!existing()) await usePlaylist(tabId, { ...entry, kind, mime: manifestMime(kind) }, text.trimStart(), url);
    } else {
      const head = await headOfResponse(response);
      if (!head?.length) return unavailable;
      const prefix = new TextDecoder().decode(head.subarray(0, 128)).trimStart();
      if (prefix.startsWith("<") || prefix.startsWith("{") || prefix.startsWith("[")) return unavailable;
      const known = /^video\//.test(mime);
      const container = prefix.slice(4, 8) === "ftyp" || prefix.startsWith("OggS") || prefix.startsWith("FLV") ||
        (prefix.startsWith("RIFF") && prefix.slice(8, 12) === "AVI ") ||
        (head[0] === 0x1a && head[1] === 0x45 && head[2] === 0xdf && head[3] === 0xa3);
      if (!known && !(OCTET_MIMES.has(mime) && container)) return unavailable;
      if (!container && /^(?:access denied|unauthorized|forbidden|error|not found|expired|sign in|log in)/i.test(prefix)) return unavailable;
      const size = responseSize(200, "", response.headers.get("content-length"), response.headers.get("content-encoding"), hasRangeParams(hint.url));
      const details = await globalThis.KlippoMediaHead?.mediaHeadDetails(head, async () => null, size);
      if (details?.segment || details?.hasVideo === false) return unavailable;
      if (!await current()) return expired;
      if (!existing()) await addMedia(tabId, { ...entry, kind: "file", size, mime: known ? mime : MEDIA_EXTS[extOf(url)] || "video/mp4",
        encrypted: !!details?.encrypted, hasVideo: details?.hasVideo, hasAudio: details?.hasAudio }, true);
    }
    return result();
  } catch {
    return unavailable;
  } finally {
    clearTimeout(timer);
    controller.abort();
  }
}
