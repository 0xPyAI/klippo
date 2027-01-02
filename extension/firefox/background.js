// Klippo browser integration.
//
// - Hands browser downloads to the Klippo native host. The host decides (from
//   Klippo's "File types" and exception list) whether to take a download;
//   when it does, the browser's own download is cancelled.
// - Finds the video and audio streams that pages load, like the "Download
//   this video" panel. content.js shows them over the video, popup.js in the
//   toolbar. Both send the chosen stream to Klippo.

// media_head.js reads the details of video files (Firefox loads it from the manifest).
if (typeof importScripts === "function") importScripts("media_urls.js", "playlist_worker.js", "media_head.js", "transfers.js");

const HOST = "org.klippo.downloader";
// Independent of the store version. Increment for every new extension distribution.
const EXTENSION_BUILD = 2027010204;
const AUDIO_PICKER_BUILD = 2027010201;
const DASH_ENCODING_BUILD = 2026122907;
const CAPTURE_FORMATS_BUILD = 2026122906;
const TRACK_SELECTION_BUILD = 2026122905;
const DASH_CAPTURE_BUILD = 2026122902;
const HLS_SECTIONS_BUILD = 2026122903;
const ADVANCED_LIVE_BUILD = 2026122904;
const api = globalThis.browser ?? globalThis.chrome;
const actionApi = api.action ?? api.browserAction;

const MAX_ITEMS = 40;
// Smaller media responses are nearly always stream segments or previews.
const MIN_FILE_SIZE = 300 * 1024;
const MIN_AUDIO_SIZE = 32 * 1024;
// DASH-style audio files are often sent as video/mp4; their names tell them apart.
const AUDIO_NAME = /audio/i;
// A navigation keeps media found this recently (it belongs to the new page).
const KEEP_ON_NAVIGATION_MS = 1500;

const SKIP_TYPES = new Set(["image", "imageset", "script", "stylesheet", "font", "ping", "csp_report", "beacon", "websocket", "web_manifest", "speculative"]);
const OCTET_MIMES = new Set(["", "application/octet-stream", "binary/octet-stream", "application/mp4", "application/force-download"]);
const MEDIA_EXTS = {
  mp4: "video/mp4", m4v: "video/mp4", webm: "video/webm", mkv: "video/x-matroska", mov: "video/quicktime",
  flv: "video/x-flv", avi: "video/x-msvideo", wmv: "video/x-ms-wmv", "3gp": "video/3gpp", ogv: "video/ogg",
  mpg: "video/mpeg", mpeg: "video/mpeg", mp3: "audio/mpeg", m4a: "audio/mp4", aac: "audio/aac",
  ogg: "audio/ogg", oga: "audio/ogg", opus: "audio/opus", wav: "audio/wav", flac: "audio/flac", wma: "audio/x-ms-wma",
};
const MIME_EXTS = {
  "video/mp4": "mp4", "video/webm": "webm", "video/x-matroska": "mkv", "video/quicktime": "mov", "video/x-flv": "flv",
  "video/mp2t": "ts", "video/vnd.dlna.mpeg-tts": "m2ts", "video/x-msvideo": "avi", "video/x-ms-wmv": "wmv", "video/3gpp": "3gp", "video/ogg": "ogv", "video/mpeg": "mpg",
  "audio/mpeg": "mp3", "audio/mp3": "mp3", "audio/mp4": "m4a", "audio/x-m4a": "m4a", "audio/aac": "aac", "audio/ogg": "ogg",
  "audio/opus": "opus", "audio/wav": "wav", "audio/x-wav": "wav", "audio/webm": "weba", "audio/flac": "flac",
};

// ---------------------------------------------------------------------------
// Settings and native host
// ---------------------------------------------------------------------------

async function isEnabled() {
  const { enabled = true } = await api.storage.local.get("enabled");
  return enabled;
}

/** The cookies for `url`; a download of a private window uses that window's cookies. */
async function cookieHeader(url, incognito) {
  try {
    const query = { url };
    if (incognito) {
      // Chromium names its private store "1", Firefox "firefox-private".
      const stores = await api.cookies.getAllCookieStores();
      const store = stores.find((s) => s.incognito) || stores.find((s) => s.id === "1" || s.id === "firefox-private");
      if (!store) return "";
      query.storeId = store.id;
    }
    const cookies = await api.cookies.getAll(query);
    return cookies.map((c) => `${c.name}=${c.value}`).join("; ");
  } catch (e) {
    return "";
  }
}

// Report the browser family, extension version, build and capture switch.
// No browsing addresses or profile identifiers go into connection diagnostics.
async function connectionInfo() {
  const ua = navigator.userAgent || "";
  let name = "Chrome";
  if (/Firefox\//.test(ua)) name = "Firefox";
  else if (/Edg\//.test(ua)) name = "Edge";
  else if (/OPR\//.test(ua)) name = "Opera";
  else if (/Vivaldi\//.test(ua)) name = "Vivaldi";
  else {
    try {
      if (await navigator.brave?.isBrave?.()) name = "Brave";
    } catch {}
  }
  return { name, version: api.runtime.getManifest()?.version || "", build: EXTENSION_BUILD, capture: await isEnabled() };
}

async function sendToHost(message) {
  if (message.action === "ping" || message.action === "config") {
    message = { ...message, browser_info: await connectionInfo() };
    hostConfig.browser = message.browser_info.name;
  }
  return api.runtime.sendNativeMessage(HOST, message);
}

/** Options > General of Klippo: special keys and context menu items. */
const hostConfig = { build: 0, browser: "", keys: null, menu: { download: true, last_video: true, videos: true, all_links: true }, panel: null, captureFetched: false, magnet: false, drm: false, at: 0 };

let configLoading = null;
/** Reads the settings from Klippo (at most once a minute). A caller during a read gets that read's answer. */
function loadConfig(force) {
  if (configLoading) return configLoading;
  if (!force && Date.now() - hostConfig.at < 60000) return Promise.resolve();
  hostConfig.at = Date.now();
  const job = (async () => {
    try {
      const r = await sendToHost({ action: "config" });
      if (!r || r.status !== "ok") return;
      hostConfig.build = r.extension_build || 0;
      hostConfig.sites = new Map(Object.entries(r.site_presets || {}));
      restored.then(scheduleProgress);
      hostConfig.keys = r.keys || null;
      hostConfig.quality = r.video_quality || "Best";
      hostConfig.audioLanguages = Array.isArray(r.audio_languages) ? r.audio_languages : [];
      hostConfig.panel = r.panel || null;
      hostConfig.captureFetched = r.capture_fetched === true;
      // An older Klippo sends no "magnet": magnet links then stay with the browser.
      hostConfig.magnet = r.magnet === true;
      // A Klippo with content keys or a Widevine device can save protected streams.
      hostConfig.drm = r.drm === true;
      if (r.menu && JSON.stringify(r.menu) !== JSON.stringify(hostConfig.menu)) {
        hostConfig.menu = r.menu;
        buildMenus();
      }
    } catch (e) {}
  })();
  configLoading = job;
  job.finally(() => {
    if (configLoading === job) configLoading = null;
  });
  return job;
}

/** The last link clicked in a page, with the keys held (content.js reports it). */
let lastClick = null;
/** Keys held right now in the active page (for "start in X seconds" pages). */
let keysNow = { alt: false, shift: false, ctrl: false, ins: false, time: 0 };

function sameUrl(a, b) {
  try {
    const x = new URL(a);
    const y = new URL(b);
    return x.href.split("#")[0] === y.href.split("#")[0];
  } catch (e) {
    return false;
  }
}

/** The browser's own fixed proxy as scheme://host:port ("" for direct or system). */
async function browserProxy() {
  try {
    if (!api.proxy || !api.proxy.settings) return "";
    const s = await api.proxy.settings.get({});
    const v = s && s.value;
    if (v && v.mode === "fixed_servers" && v.rules) {
      const p = v.rules.singleProxy || v.rules.proxyForHttps || v.rules.proxyForHttp;
      if (p && p.host) {
        const scheme = p.scheme === "socks5" ? "socks5h" : p.scheme === "socks4" ? "socks4" : "http";
        return `${scheme}://${p.host}:${p.port || (scheme === "http" ? 80 : 1080)}`;
      }
    }
    if (v && v.proxyType === "manual") {
      if (v.http) return "http://" + v.http.replace(/^https?:\/\//, "");
      if (v.socks) return (v.socksVersion === 4 ? "socks4://" : "socks5h://") + v.socks.replace(/^socks\d?:\/\//, "");
    }
  } catch (e) {}
  return "";
}

function matchingClick(item) {
  if (!lastClick || Date.now() - lastClick.time >= 10000 || !!lastClick.private !== !!item.incognito) return null;
  return sameUrl(lastClick.url, item.url) || sameUrl(lastClick.url, item.finalUrl) ? lastClick : null;
}

/** "Using special keys": "prevent", "force" or "" for this download. */
function keyDecision(item) {
  const cfg = hostConfig.keys;
  if (!cfg) return "";
  let held = null;
  if (cfg.check_click) {
    held = matchingClick(item);
  } else if (!!keysNow.private === !!item.incognito && Date.now() - keysNow.time < 30000) {
    held = keysNow;
  }
  if (!held) return "";
  const pressed = (set) => !!set && ((set.alt && held.alt) || (set.shift && held.shift) || (set.ctrl && held.ctrl) || (set.ins && held.ins));
  if (cfg.prevent && cfg.prevent.enabled && pressed(cfg.prevent)) return "prevent";
  if (cfg.force && cfg.force.enabled && pressed(cfg.force)) {
    const web = /^(text\/html|text\/css|image\/|application\/(x-)?javascript)/i.test(item.mime || "");
    if (!(cfg.skip_web && web)) return "force";
  }
  return "";
}

function baseName(path) {
  return path ? path.split(/[\\/]/).pop() : "";
}

// ---------------------------------------------------------------------------
// Download capture
// ---------------------------------------------------------------------------

// TorUpload's file page is a form, and the download can be valid only for
// the browser request that followed it. Never submit that form a second time.
function torUploadUrl(address) {
  if (!/^https?:\/\//i.test(address)) return null; // avoid parsing large data URLs
  try {
    const url = new URL(address);
    if (/(^|\.)torupload\.com\.?$/i.test(url.hostname)) return url;
  } catch {}
  return null;
}

function torUploadSource(item) {
  // A redirect can finish on a different file server. Keep the page address
  // when known, without its query, fragment or temporary download path.
  const site = torUploadUrl(item.referrer) || torUploadUrl(item.url) || torUploadUrl(item.finalUrl);
  if (!site) return "";
  return site.origin + (/^\/(?:filedl|file)\/[\w-]+\/?$/i.test(site.pathname) ? site.pathname : "/");
}

function torUploadRequest(details) {
  return [details.url, details.documentUrl, details.originUrl, details.initiator].some(torUploadUrl);
}

function isSavedPage(item) {
  const mime = (item.mime || "").split(";", 1)[0].trim().toLowerCase();
  return ["text/html", "application/xhtml+xml", "multipart/related", "message/rfc822"].includes(mime)
    || /\.(?:[sx]?html?|mht(?:ml)?)$/i.test(item.filename || "");
}

registerTransfers();

/** True only when the original browser transfer was cancelled. */
async function offer(item) {
  const generation = captureGeneration;
  await Promise.all([restored, sitesReady]);
  if (routeLookups.size) await Promise.all(routeLookups.values());
  function skip(reason) {
    logCapture(reason, item.incognito);
    return false;
  }
  if (!(await isEnabled())) return skip("off");
  const url = item.finalUrl || item.url;
  if (!/^(https?|ftp|blob|data):/i.test(url)) return false;
  const mode = transferMode(item) ||
    (wantsBrowser(item.referrer, item.url, item.finalUrl, matchingClick(item)?.origin) ? "chosen" : "");
  if (isSavedPage(item)) return skip("page");
  if (item.state && item.state !== "in_progress" && !(mode && item.state === "complete")) return false;
  await loadConfig(false);
  const keys = keyDecision(item);
  if (keys === "prevent") return skip("prevented");
  if (hostConfig.panel?.no_auto_capture && keys !== "force" && /^(video|audio)\//i.test(item.mime || "")) return skip("player");
  if (generation !== captureGeneration) return skip("off");
  if (mode) {
    await trackBrowserDownload(item, mode, keys === "force", generation);
    return false;
  }

  // A filename event may refer to an earlier download with a reused ID.
  const intent = { start: item.startTime, private: !!item.incognito };
  const current = async () => {
    const [now] = await api.downloads.search({ id: item.id }).catch(() => []);
    return matchesDownload(intent, now) ? now : null;
  };
  let resp;
  try {
    const proxy = await browserProxy();
    const cookies = await cookieHeader(url, item.incognito);
    const before = await current();
    if (before?.state !== "in_progress") return skip(before?.state === "complete" ? "kept" : "missing");
    if (generation !== captureGeneration) return skip("off");
    resp = await sendToHost({
      action: "download",
      force: keys === "force",
      browser_proxy: proxy || null,
      url,
      referer: item.referrer || "",
      private: !!item.incognito,
      cookies,
      user_agent: navigator.userAgent,
      filename: baseName(item.filename),
      file_size: validBytes(before.totalBytes) || validBytes(item.totalBytes),
      mime: item.mime || "",
    });
  } catch (e) {
    return skip("offline");
  }

  if (resp && resp.status === "ok") {
    const beforeCancel = await current();
    if (beforeCancel?.state === "complete") return skip("kept");
    if (beforeCancel?.state !== "in_progress" || generation !== captureGeneration) return skip("uncanceled");
    try {
      await api.downloads.cancel(item.id);
    } catch {
      return skip("uncanceled"); // Release Chromium's filename prompt.
    }
    const now = await current();
    if (now?.state === "complete") return skip("kept");
    if (now?.state !== "interrupted" || (now.error && now.error !== "USER_CANCELED")) return skip("uncanceled");
    try { await api.downloads.erase({ id: item.id }); } catch {}
    logCapture("handed", item.incognito);
    return true;
  }
  return skip(resp?.status === "ignored" ? "ignored" : "rejected");
}

if (api.downloads.onDeterminingFilename) {
  // Chromium: the final file name is known here, which helps "download.php?id=1"
  // links. The browser waits for the name until Klippo has decided, so a quick
  // file does not end up in both places.
  api.downloads.onDeterminingFilename.addListener((item, suggest) => {
    offer(item).then(
      (taken) => {
        if (!taken) suggest();
      },
      () => suggest()
    );
    return true;
  });
} else {
  api.downloads.onCreated.addListener((item) => offer(item).catch(() => false));
}

// ---------------------------------------------------------------------------
// Media found in tabs
// ---------------------------------------------------------------------------

/** tabId -> media items, oldest first. */
const media = new Map();
/** tabId -> playlists already fetched, so each one is read once in a page. */
const inspected = new Map();

/** The tab lists that session storage keeps: name -> (tabId -> value). */
const savedLists = { media };
// klippo:youtube-start
/** tabId -> { info, templates, ad } for YouTube pages (see the YouTube section). */
const youtube = new Map();
savedLists.youtube = youtube;
// klippo:youtube-end

// The service worker can stop at any time; session storage keeps the lists.
const sessionStore = api.storage.session;
// Signature of the context menu now built, kept across restarts so the menu is
// not removed and rebuilt on every wake; that race sometimes left the browser
// with no "Download with Klippo" item.
let menuSignature = null;
const restored = sessionStore
  ? sessionStore
      .get([...Object.keys(savedLists), "menuSig", "browserImports", "browserRecovery", "captureLog"])
      .then((saved) => {
        restoreTransfers(saved);
        if (typeof saved.menuSig === "string") menuSignature = saved.menuSig;
        for (const [name, list] of Object.entries(savedLists)) {
          for (const [tabId, value] of Object.entries(saved[name] || {})) {
            if (!list.has(Number(tabId))) list.set(Number(tabId), value);
          }
        }
      })
      .catch(() => {})
  : Promise.resolve();

let saveTimer = null;
function persist() {
  if (!sessionStore) return;
  clearTimeout(saveTimer);
  saveTimer = setTimeout(
    () => sessionStore.set(Object.fromEntries(Object.entries(savedLists).map(([name, list]) => [name, Object.fromEntries(list)]))).catch(() => {}),
    300
  );
}

function headerMap(headers) {
  const map = {};
  for (const { name, value } of headers || []) map[name.toLowerCase()] = value ?? "";
  return map;
}

const HEIGHTS = new Set([144, 180, 240, 270, 288, 360, 480, 540, 576, 720, 1080, 1440, 2160, 4320]);

// Keep the original signed URL intact. Meta's efg metadata can include
// unquoted 64-bit IDs that would collide if parsed as JavaScript Numbers.
function encodingInfo(url) {
  const encoded = url?.searchParams.get("efg");
  if (!encoded || encoded.length > 4096) return null;
  try {
    const json = atob(encoded.replace(/[- ]/g, "+").replace(/_/g, "/"));
    return JSON.parse(json.replace(/("(?:xpv_asset_id|video_id)"\s*:\s*)(\d+)(?=\s*[,}])/g, '$1"$2"'));
  } catch {
    return null;
  }
}

// A Reel's MP4 tracks can use different CDN hosts and folders. Only use
// Instagram media metadata for this association, never arbitrary sites.
function instagramTrack(url, info, page, mime) {
  if (!url || url.protocol !== "https:" || url.username || url.password || url.port) return null;
  if (!["video/mp4", "audio/mp4", "audio/x-m4a", "video/x-m4v"].includes(mime)) return null;
  const tag = typeof info?.vencode_tag === "string" ? info.vencode_tag : "";
  const igHost = /(^|\.)(?:cdninstagram|instagram)\.com$/i.test(url.hostname);
  const fbHost = /(^|\.)fbcdn\.net$/i.test(url.hostname);
  if (!igHost) {
    if (!fbHost) return null;
    const fromInstagram = info?.client_name === "ig" || /^ig[._-]/i.test(tag) ||
      url.hostname.startsWith("instagram.") || /(^|\.)instagram\.com$/i.test(webAddress(page)?.hostname);
    if (!fromInstagram) return null;
  }
  const id = value => typeof value === "string" && /^[1-9]\d{0,24}$/.test(value) ? value : "";
  return {
    instagram: true,
    igAsset: id(info?.xpv_asset_id),
    igVideo: id(info?.video_id),
    igAudio: /(?:^|[._-])(?:audio|heaac|aac)(?:[._-]|$)/i.test(tag),
    igDash: /(?:^|[._-])dash(?:[._-]|$)/i.test(tag) && !/progressive/i.test(tag),
  };
}

/**
 * The picture height that an address names ("720p", "1280x720", "DASH_720", or
 * the "vencode_tag" in Facebook's "efg" parameter); 0 when it names none. The
 * file's own details (fileDetails) replace this guess.
 */
function qualityFromUrl(url, info = encodingInfo(webAddress(url))) {
  let text = "";
  try {
    text = decodeURIComponent(new URL(url).pathname);
    if (typeof info?.vencode_tag === "string") text += " " + info.vencode_tag;
  } catch (e) {
    return 0;
  }
  const size = /(?:^|[^\da-z])(\d{3,4})x(\d{3,4})(?![\da-z])/i.exec(text);
  if (size) {
    const short = Math.min(Number(size[1]), Number(size[2]));
    if (short >= 120 && Math.max(Number(size[1]), Number(size[2])) / short <= 3) return short;
  }
  for (const re of [/(?:^|[^\da-z])(\d{3,4})p(?:\d\d)?(?![\da-z])/i, /dash_(\d{3,4})(?!\d)/i]) {
    const m = re.exec(text);
    if (m && HEIGHTS.has(Number(m[1]))) return Number(m[1]);
  }
  return 0;
}

function dispositionName(value) {
  if (!value) return "";
  const star = /filename\*\s*=\s*[^']*'[^']*'([^;]+)/i.exec(value);
  if (star) {
    try {
      return decodeURIComponent(star[1].trim());
    } catch (e) {}
  }
  const plain = /filename\s*=\s*"?([^";]+)"?/i.exec(value);
  return plain ? plain[1].trim() : "";
}

function validBytes(n) {
  return Number.isSafeInteger(n) && n > 0 ? n : null;
}

// A 206 Content-Length covers only the requested slice. Compressed response
// lengths describe the wire encoding, not the saved file.
function responseSize(status, range, length, encoding, partial) {
  if (encoding && encoding.toLowerCase() !== "identity") return null;
  if (range) {
    const m = /^bytes\s+(\d+)-(\d+)\/(\d+)\s*$/i.exec(range);
    if (!m || +m[1] > +m[2] || +m[2] >= +m[3]) return null;
    if (length && Number(length) !== +m[2] - +m[1] + 1) return null;
    return validBytes(+m[3]);
  }
  return status === 200 && !partial && /^\d+$/.test(length) ? validBytes(Number(length)) : null;
}

/** Returns a media item for a response, or null. */
function classify(details) {
  if (details.tabId < 0 || SKIP_TYPES.has(details.type) || (details.method && details.method !== "GET")) return null;
  if (!/^https?:/i.test(details.url) || details.statusCode >= 300) return null;
  if (flaticonRequest(details.url)) return null; // Even MP4 icons need the original browser request.
  // googlevideo.com (YouTube) stream addresses are never offered: they serve
  // only their first megabyte to other programs.
  if (/^https?:\/\/[^/]*\.googlevideo\.com\//i.test(details.url)) return null;
  const h = headerMap(details.responseHeaders);
  if (attachmentDisposition(h["content-disposition"]) && attachmentMode(details)) return null;
  const mime = mediaMime(h["content-type"]);
  if (notMedia(mime) || mediaPart(details.url, mime)) return null;
  const ext = extOf(details.url);
  // ASX can be served as video/x-ms-asf. Only its entries are videos.
  if (["asx", "rss", "atom"].includes(ext) || mime === "video/x-ms-asx" ||
      mime === "video/x-ms-asf" && ext === "xml") return null;
  const base = {
    key: mediaKey(details.url),
    url: mediaKey(details.url),
    referer: mediaAddress(details.documentUrl) || (details.frameId > 0 ? mediaAddress(details.initiator) : ""),
    name: dispositionName(h["content-disposition"]),
    ...mediaFrames(details.frameId),
    time: Date.now(),
  };
  const nameExt = (/\.([a-z0-9]{1,5})$/i.exec(base.name || "") || ["", ""])[1].toLowerCase();
  const kind = manifestKind(details.url, mime, base.name, !MEDIA_EXTS[ext] && !MEDIA_EXTS[nameExt]);
  if (kind) return { ...base, kind, mime: manifestMime(kind), size: null,
    ...(smoothAddress(details.url, mime) && { smooth: true, needsCaptureFormats: true, unverified: true }),
    ...(kind === "hls" && needsHlsCheck(details.url, mime, base.name) && { unverified: true }) };

  // Octet or "force download" media: name the type from the address extension,
  // or from the Content-Disposition file name when the address has none.
  let type = "";
  if (mime.startsWith("video/") || mime.startsWith("audio/")) type = mime;
  else if (OCTET_MIMES.has(mime) && (MEDIA_EXTS[ext] || MEDIA_EXTS[nameExt])) type = MEDIA_EXTS[ext] || MEDIA_EXTS[nameExt];
  const url = webAddress(details.url);
  const params = url?.searchParams;
  // Some video hosts name the type and length in the address (mime=, clen=).
  const urlMime = params && params.get("mime");
  if (!type && urlMime && /^(video|audio)\//.test(urlMime)) type = urlMime;
  if (!type) return null;

  const size = responseSize(details.statusCode, h["content-range"], h["content-length"], h["content-encoding"], hasRangeParams(details.url));
  // A URL hint must never replace a measured length on later range requests.
  const sizeHint = !size && params ? validBytes(Number(params.get("clen"))) : null;
  // Even very short Instagram audio can arrive as video/mp4 with an opaque name.
  const info = encodingInfo(url);
  const ig = instagramTrack(url, info, details.documentUrl || details.initiator || details.originUrl, type);
  const minimum = type.startsWith("audio/") || AUDIO_NAME.test(fileName(details.url)) ? MIN_AUDIO_SIZE : MIN_FILE_SIZE;
  if (size !== null && size < minimum && !ig) return null;
  const height = qualityFromUrl(details.url, info);
  return { ...base, ...ig, kind: "file", mime: type, size, sizeHint, qualityHint: height ? `${height}p` : "" };
}

function attr(attrs, key) {
  const match = new RegExp(`(?:^|,)\\s*${key}\\s*=\\s*("[^"]*"|[^,]*)`).exec(attrs);
  return match ? match[1].trim().replace(/^"|"$/g, "") : "";
}

// ---------------------------------------------------------------------------
// DRM metadata: manifest ContentProtection / EXT-X-KEY and EME license hints
// ---------------------------------------------------------------------------

/** tabId -> latest DRM hints observed in the page (license URL, PSSH, key system). */
const tabDrm = new Map();
const DRM_TTL = 30 * 60 * 1000;

function validPssh(value) {
  if (typeof value !== "string") return "";
  const compact = value.replace(/\s+/g, "");
  if (!compact || compact.length > 131072 || compact.length % 4 === 1 || !/^[A-Za-z0-9+/_=-]+$/.test(compact)) return "";
  return compact;
}

function drmSystemFromText(text, format = "", uri = "") {
  const lower = (String(text || "") + " " + String(format || "")).toLowerCase();
  if (lower.includes("edef8ba9-79d6-4ace-a3c8-27dcd51d21ed") || /widevine/.test(lower)) return "widevine";
  if (lower.includes("9a04f079-9840-4286-ab92-e65be0885f95") || /playready/.test(lower)) return "playready";
  if (lower.includes("e2719d58-a985-b3c9-781a-b030af78d30e") || /clearkey/i.test(format)) return "clearkey";
  if (lower.includes("fairplay") || /skd:/i.test(uri) || /fairplay/i.test(format)) return "fairplay";
  return "";
}

function drmSystemFromKeySystem(system) {
  const s = String(system || "").toLowerCase();
  if (s.includes("widevine")) return "widevine";
  if (s.includes("playready")) return "playready";
  if (s.includes("fairplay")) return "fairplay";
  if (s.includes("clearkey")) return "clearkey";
  return "";
}

function cleanLicenseUrl(value) {
  try {
    const u = new URL(String(value || "").trim());
    if (!/^https?:$/.test(u.protocol) || u.username || u.password || u.href.length > 2048) return "";
    return u.href;
  } catch { return ""; }
}

function drmFromDash(text) {
  const info = { system: "", scheme: "", pssh: [], license_url: "" };
  info.system = drmSystemFromText(text);
  const protection = /<(?:\w+:)?ContentProtection\b([^>]*)>/gi;
  let m;
  while ((m = protection.exec(text))) {
    const attrs = m[1];
    const schemeId = xmlAttr(attrs, "schemeIdUri").toLowerCase();
    const value = xmlAttr(attrs, "value").toLowerCase();
    if (schemeId.includes("mp4protection") && /^(?:cenc|cbcs|cens|cbc1)$/.test(value)) info.scheme = value;
    if (/^urn:uuid:/.test(schemeId) && !info.system) info.system = drmSystemFromText(schemeId);
  }
  for (const match of text.matchAll(/<(?:\w+:)?pssh\b[^>]*>([^<]{4,200000})<\/(?:\w+:)?pssh\s*>/gi)) {
    if (info.pssh.length >= 16) break;
    const value = validPssh(match[1]);
    if (value) info.pssh.push(value);
  }
  const laurl = /<(?:\w+:)?Laurl\b[^>]*>([^<]{1,2048})<\/(?:\w+:)?Laurl\s*>/i.exec(text);
  if (laurl) info.license_url = cleanLicenseUrl(laurl[1].replace(/&amp;/g, "&"));
  return info.system || info.pssh.length || info.license_url || info.scheme ? info : null;
}

function drmFromHls(text) {
  const info = { system: "", scheme: "", pssh: [], license_url: "" };
  for (const line of String(text || "").split(/\r?\n/)) {
    const trimmed = line.trim();
    if (!trimmed.startsWith("#EXT-X-KEY:") && !trimmed.startsWith("#EXT-X-SESSION-KEY:")) continue;
    const attrs = trimmed.slice(trimmed.indexOf(":") + 1);
    const method = (attr(attrs, "METHOD") || "").toUpperCase();
    const format = (attr(attrs, "KEYFORMAT") || "identity").toLowerCase();
    if (method === "NONE" || (method === "AES-128" && format === "identity")) continue;
    const uri = attr(attrs, "URI");
    if (!info.system) info.system = drmSystemFromText(uri, format, uri);
    if (!info.scheme) info.scheme = /^SAMPLE-AES-(?:CTR|CENC)$/.test(method) ? "cenc" : "cbcs";
    const split = uri.indexOf(";base64,");
    if (split >= 0 && info.pssh.length < 16) {
      const value = validPssh(uri.slice(split + 8));
      if (value) info.pssh.push(value);
    }
  }
  return info.system || info.pssh.length ? info : null;
}

function rememberDrm(tabId, update) {
  if (!Number.isInteger(tabId) || !update || typeof update !== "object") return;
  const previous = tabDrm.get(tabId) || { system: "", keySystem: "", license_url: "", license_headers: {}, pssh: [], scheme: "", time: 0 };
  const next = { ...previous, pssh: previous.pssh.slice(), license_headers: { ...previous.license_headers } };
  if (typeof update.keySystem === "string" && update.keySystem.length <= 128) {
    next.keySystem = update.keySystem;
    const system = drmSystemFromKeySystem(update.keySystem);
    if (system) next.system = system;
  }
  const licenseUrl = cleanLicenseUrl(update.licenseUrl);
  if (licenseUrl) next.license_url = licenseUrl;
  if (update.headers && typeof update.headers === "object") {
    const headers = {};
    for (const [name, value] of Object.entries(update.headers).slice(0, 24)) {
      if (typeof name !== "string" || typeof value !== "string" || name.length > 128 || value.length > 8192) continue;
      if (!/^[A-Za-z0-9_.!~*'()-]+$/.test(name)) continue;
      headers[name] = value;
    }
    next.license_headers = headers;
  }
  for (const value of (Array.isArray(update.pssh) ? update.pssh : [update.pssh]).slice(0, 8)) {
    const pssh = validPssh(value);
    if (pssh && next.pssh.length < 16 && !next.pssh.includes(pssh)) next.pssh.push(pssh);
  }
  next.time = Date.now();
  tabDrm.set(tabId, next);
  changed(tabId);
}

/** DRM metadata for one protected item: manifest fields first, page EME hints next. */
function drmForItem(item, tabId) {
  const hints = tabDrm.get(tabId);
  const fresh = hints && Date.now() - hints.time < DRM_TTL ? hints : null;
  const own = item?.drm && typeof item.drm === "object" ? item.drm : {};
  const result = {
    system: own.system || fresh?.system || "",
    license_url: cleanLicenseUrl(own.license_url) || fresh?.license_url || "",
    license_headers: {},
    pssh: [],
    scheme: /^(?:cenc|cbcs|cens|cbc1)$/.test(own.scheme || "") ? own.scheme : "",
  };
  for (const [name, value] of Object.entries({ ...(fresh?.license_headers || {}), ...(own.license_headers || {}) })) {
    if (typeof name === "string" && typeof value === "string" && name.length <= 128 && value.length <= 8192 &&
        /^[A-Za-z0-9_.!~*'()-]+$/.test(name) && Object.keys(result.license_headers).length < 24) result.license_headers[name] = value;
  }
  for (const value of [...(own.pssh || []), ...(fresh?.pssh || [])]) {
    const pssh = validPssh(value);
    if (pssh && result.pssh.length < 16 && !result.pssh.includes(pssh)) result.pssh.push(pssh);
  }
  if (!result.system && item?.encrypted) result.system = "widevine";
  return result;
}

function drmDownloadable(item) {
  return item?.encrypted && hostConfig.drm === true && item.kind !== "youtube";
}

/** tabId -> files that are parts of an HLS stream (hidden from the list). */
const segmentFiles = new Map();
/** tabId -> audio playlists named by a master playlist. */
const audioPlaylists = new Map();
/** tabId -> audio playlist -> { parent: master playlist, rank: bitrate guess }. */
const audioDetails = new Map();

/** Marks an HLS audio playlist and files it under its video, after the qualities. */
function markAudio(tabId, m) {
  if (m.kind !== "hls" || !audioPlaylists.has(tabId) || !audioPlaylists.get(tabId).has(m.key)) return;
  m.audioOnly = true;
  const d = audioDetails.has(tabId) && audioDetails.get(tabId).get(m.key);
  if (d) {
    m.parent = d.parent;
    m.audioRank = d.rank;
  }
}

function tabSet(map, tabId) {
  if (!map.has(tabId)) map.set(tabId, new Set());
  return map.get(tabId);
}

function withoutQuery(url) {
  return url.split(/[?#]/)[0];
}

function codecName(codecs) {
  const c = (codecs || "").toLowerCase();
  if (/(^|,)\s*(avc1|avc3|dva1|dvav)/.test(c)) return "H.264";
  if (/(^|,)\s*(vvc1|vvi1)/.test(c)) return "VVC";
  if (/(^|,)\s*(vp08|vp8)/.test(c)) return "VP8";
  if (/(^|,)\s*(hvc1|hev1|dvhe|dvh1)/.test(c)) return "HEVC";
  if (/(^|,)\s*(vp09|vp9)/.test(c)) return "VP9";
  if (/(^|,)\s*(av01|dav1)/.test(c)) return "AV1";
  return "";
}

function byteRangeLength(value) {
  const match = /^(\d+)(?:@\d+)?$/.exec(value);
  return match && validBytes(Number(match[1]));
}

// A misleading filename or MIME type must not make playlist inspection
// buffer a whole movie. Bound both declared and chunked responses.
const MAX_MANIFEST_BYTES = 8 * 1024 * 1024;

async function manifestText(resp, current, expectedBytes = null) {
  if (Number(resp.headers?.get("content-length")) > MAX_MANIFEST_BYTES) return null;
  if (!resp.body) return resp.text();
  const reader = resp.body.getReader();
  const decoder = new TextDecoder();
  let bytes = 0;
  let text = "";
  try {
    while (current()) {
      const { done, value } = await reader.read();
      if (done) return expectedBytes && expectedBytes !== bytes ? null : text + decoder.decode();
      bytes += value.byteLength;
      if (bytes > MAX_MANIFEST_BYTES) return null;
      text += decoder.decode(value, { stream: true });
    }
    return null;
  } finally {
    reader.cancel().catch(() => {});
  }
}

// A tab may close, navigate, or replace the same URL while inspection runs.
// Keep results attached to the exact entry which started the request.
async function readManifest(tabId, key) {
  const entry = media.get(tabId)?.find(m => m.key === key);
  if (!entry) return;
  const done = tabSet(inspected, tabId);
  if (done.has(key)) return;
  done.add(key);
  const controller = new AbortController();
  runningReads.set(entry, controller);
  const current = () => !controller.signal.aborted && !originalReads.has(entry) && media.get(tabId)?.includes(entry);
  const timer = setTimeout(() => controller.abort(), 15000);
  try {
    const credentials = (await isIncognitoTab(tabId)) ? "omit" : "include";
    if (!current()) return;
    const resp = await fetch(key, { credentials, signal: controller.signal });
    if (!resp.ok || !current() || notMedia(mediaMime(resp.headers?.get("content-type")))) return;
    const body = await manifestText(resp, current);
    if (body && current()) return {
      entry, text: body.trimStart(), base: mediaAddress(resp.url) || key,
      current: () => !originalReads.has(entry) && media.get(tabId)?.includes(entry),
    };
  } catch {
    // Private or referrer-bound requests can fail. Retain the original entry.
  } finally {
    runningReads.delete(entry);
    clearTimeout(timer);
    controller.abort();
  }
}

/** Reads an HLS playlist: a master gives one entry per quality, each with its audio. */
async function inspectPlaylist(tabId, key, original) {
  const source = original || await readManifest(tabId, key);
  if (!source?.current() || !source.text.startsWith("#EXTM3U")) return;
  const { entry: master, text, base, current } = source;
  if (master.unverified) {
    if (playlistSignature(text) !== "hls") return;
    delete master.unverified;
  }
  let lines = text.split(/\r?\n/).map((l) => l.trim());

  if (lines.some(l => /^#EXT-X-(?:I-FRAMES-ONLY|IMAGES-ONLY)$/.test(l)) ||
      lines.some(l => /^#EXT-X-(?:I-FRAME|IMAGE)-STREAM-INF:/.test(l)) && !lines.some(l => l.startsWith("#EXT-X-STREAM-INF:"))) {
    if (!master.parent) retireRenditions(tabId, key);
    master.previewPlaylist = master.hidden = true;
    changed(tabId);
    return;
  }
  if (master.previewPlaylist) {
    delete master.previewPlaylist;
    master.hidden = false;
  }
  if (lines.some((l) => l.startsWith("#EXT-X-STREAM-INF:"))) {
    try {
      lines = hlsVariants(lines, base);
    } catch {
      retireRenditions(tabId, key);
      master.hidden = false;
      master.unsupported = "This playlist has an unresolved address. Refresh the player and try again.";
      changed(tabId);
      return;
    }
    const protectedMaster = lines.some(l => l.startsWith("#EXT-X-SESSION-KEY:") &&
      (!["NONE", "AES-128"].includes(attr(l.slice(19), "METHOD")) || !["", "identity"].includes(attr(l.slice(19), "KEYFORMAT"))));
    // Separate audio playlists (Klippo joins them to the video).
    const audioByGroup = new Map();
    const angles = new Map();
    for (const l of lines) {
      if (!l.startsWith("#EXT-X-MEDIA:")) continue;
      const a = l.slice(13);
      if (attr(a, "TYPE") === "VIDEO") {
        const group = attr(a, "GROUP-ID");
        const uri = attr(a, "URI");
        const target = uri ? playerAddress(uri, base) : "";
        if (!group || (uri && !target) || angles.size >= MAX_ITEMS && !angles.has(group)) continue;
        if (!angles.has(group)) angles.set(group, []);
        const alternatives = angles.get(group);
        if (alternatives.length < MAX_ITEMS) alternatives.push({
          key: target && mediaKey(target), name: attr(a, "NAME").slice(0, 80), main: attr(a, "DEFAULT") === "YES",
        });
        continue;
      }
      if (attr(a, "TYPE") !== "AUDIO") continue;
      const group = attr(a, "GROUP-ID");
      const uri = attr(a, "URI");
      if (!group || !uri && /(?:^|,)\s*URI\s*=/.test(a)) continue;
      // A missing URI is a real in-band track. It participates in
      // language selection but must never create another download.
      const url = uri ? mediaKey(mediaAddress(uri, base)) : "";
      if (uri && (!url || url === key)) continue;
      if (url) {
        tabSet(audioPlaylists, tabId).add(url);
        const rank = Math.max(0, ...(group.match(/\d+/g) || ["0"]).map(Number));
        if (!audioDetails.has(tabId)) audioDetails.set(tabId, new Map());
        audioDetails.get(tabId).set(url, { parent: key, rank });
      }
      if (!audioByGroup.has(group)) audioByGroup.set(group, []);
      audioByGroup.get(group).push({
        url, isDefault: attr(a, "DEFAULT") === "YES", lang: attr(a, "LANGUAGE").slice(0, 48),
        name: videoLabel(attr(a, "NAME"), 80), role: hlsRole(attr(a, "NAME"), attr(a, "CHARACTERISTICS")),
      });
    }
    if ([...audioByGroup.values()].some(group => group.length > 1)) await loadAudioPreferences(tabId);
    if (!current()) return;
    const selectedAudio = new Map();
    for (const [group, tracks] of audioByGroup) selectedAudio.set(group, preferredAudio(tracks, audioLanguages(tabId)) || tracks[0]);
    // The larger number in an audio playlist's name is usually its bitrate (AUDIO_128 > AUDIO_64).
    const audioScore = (url) => Math.max(0, ...(withoutQuery(url).split("/").pop().match(/\d+/g) || ["0"]).map(Number));
    const variants = [];
    const seen = new Map();
    for (let i = 0; i < lines.length; i++) {
      if (!lines[i].startsWith("#EXT-X-STREAM-INF:")) continue;
      const attrs = lines[i].slice(18);
      // A missing URI cannot borrow the next quality's address. Walk the
      // playlist once, even when there are many comments or broken entries.
      let uri = "";
      while (i + 1 < lines.length && !lines[i + 1].startsWith("#EXT-X-STREAM-INF:")) {
        const line = lines[++i];
        if (line && !line.startsWith("#")) {
          uri = line;
          break;
        }
      }
      if (!uri) continue;
      const vkey = mediaKey(mediaAddress(uri, base));
      if (!vkey || vkey === key) continue;
      const resolution = attr(attrs, "RESOLUTION");
      // Name by the short side, so a portrait 720x1280 video is "720p".
      const [w, h] = resolution.split("x").map(Number);
      const height = w && h ? Math.min(w, h) : 0;
      const audioGroup = attr(attrs, "AUDIO");
      const audio = selectedAudio.get(audioGroup);
      // AAC joins into MP4 and TS alike; AC-3/E-AC-3 copies of a quality come second.
      const codecs = attr(attrs, "CODECS").toLowerCase();
      const aac = !/(^|,)\s*(ac-3|ec-3)/.test(codecs) || codecs.includes("mp4a");
      const rank = (a, isAac) => (a ? (isAac ? 1e9 : 0) + audioScore(a.url || a) : -1);
      const bandwidth = validBytes(Number(attr(attrs, "BANDWIDTH"))) || 0;
      const averageBandwidth = validBytes(Number(attr(attrs, "AVERAGE-BANDWIDTH"))) || 0;
      const group = attr(attrs, "VIDEO");
      const alternatives = group && angles.get(group);
      const primary = alternatives && (alternatives.find(a => a.key === vkey) || alternatives.find(a => !a.key));
      const known = seen.get(vkey);
      if (known) {
        // The same quality listed for another audio group: keep the better audio.
        if (audio && rank(audio, aac) > rank(known.audioUrl, known.aac)) {
          Object.assign(known, { audioUrl: audio.url, audioGroup, aac, bandwidth, averageBandwidth });
        }
        continue;
      }
      const hasAudioCodec = /mp4a|ac-3|ec-3|ac-4|opus|vorbis|flac|alac|mp3/.test(codecs);
      const audioOnly = !resolution && !group && !!codecs &&
        codecs.split(",").every(c => /^(?:mp4a|ac-3|ec-3|ac-4|opus|vorbis|flac|alac|mp3)(?:\.|$)/.test(c.trim()));
      const variant = {
        key: vkey, audioOnly,
        angle: primary?.name || "",
        withAudio: !audioOnly && (hasAudioCodec || !!audio),
        noAudio: !audio && codecs !== "" && !hasAudioCodec,
        bandwidth,
        averageBandwidth,
        quality: height ? `${height}p` : "",
        codec: codecName(attr(attrs, "CODECS")),
        fps: frameMilli(attr(attrs, "FRAME-RATE")),
        range: videoRange(codecs, ({ SDR: 1, PQ: 16, HLG: 18 })[attr(attrs, "VIDEO-RANGE")]),
        resolution,
        audioUrl: !audioOnly && audio ? audio.url : "",
        audioGroup: audioOnly ? "" : audioGroup,
        aac,
      };
      seen.set(vkey, variant);
      variants.push(variant);
      for (const camera of alternatives || []) {
        if (!camera.key || camera.key === key || seen.has(camera.key) || variants.length >= MAX_ITEMS - 1) continue;
        const alternate = { ...variant, key: camera.key, angle: camera.name };
        seen.set(camera.key, alternate);
        variants.push(alternate);
      }
      if (variants.length >= MAX_ITEMS - 1) break;
    }
    const list = media.get(tabId);
    const keep = new Set(seen.keys());
    for (const group of audioByGroup.values()) for (const track of group) {
      if (!track.url) continue;
      replaced.get(tabId)?.delete(track.url);
      keep.add(track.url);
    }
    retireRenditions(tabId, key, keep);
    const masterDrm = protectedMaster ? drmFromHls(lines.join("\n")) : null;
    if (protectedMaster) master.encrypted = true;
    if (masterDrm) master.drm = masterDrm;
    if (!variants.length) {
      master.hidden = false;
      changed(tabId);
      return; // keep the original playlist if none of its entries are usable
    }
    master.hidden = true;
    // Keep alternatives once per master for later audio preference changes.
    master.audioGroups = Object.fromEntries([...audioByGroup].filter(([, tracks]) => tracks.length > 1)
      .map(([group, tracks]) => [group, sameTracks(master.audioGroups?.[group], tracks)]));
    for (const m of list) markAudio(tabId, m);
    // Preloaded media playlists can finish inspection before their master.
    const loaded = list.find(m => seen.has(m.key) && !m.audioOnly && m.duration && !m.live);
    const broadcasting = !!master?.live || list.some(m => seen.has(m.key) && !m.audioOnly && m.live);
    variants.sort((a, b) => b.bandwidth - a.bandwidth);
    for (const v of variants) {
      if (!current()) return;
      const existing = list.find(m => m.key === v.key);
      // A renewed master can also drop a language or camera name.
      if (existing) Object.assign(existing, { audioUrl: v.audioUrl, audioGroup: v.audioGroup, angle: v.angle, codec: v.codec, range: v.range });
      await addMedia(tabId, {
        key: v.key,
        url: v.key,
        kind: "hls",
        mime: "application/vnd.apple.mpegurl",
        quality: v.quality,
        angle: v.angle,
        codec: v.codec,
        fps: v.fps,
        range: v.range,
        resolution: v.resolution,
        bandwidth: v.bandwidth,
        averageBandwidth: v.averageBandwidth,
        live: existing?.live ?? broadcasting,
        encrypted: protectedMaster || !!existing?.encrypted,
        ...(masterDrm && { drm: masterDrm }),
        duration: existing?.live || broadcasting ? null : existing?.duration || loaded?.duration,
        fmp4: existing?.fmp4 ?? loaded?.fmp4,
        audioUrl: v.audioUrl,
        audioGroup: v.audioGroup,
        audioOnly: v.audioOnly,
        audioRank: v.audioOnly ? v.bandwidth : 0,
        withAudio: v.withAudio,
        noAudio: v.noAudio,
        parent: key,
        referer: master.referer || "",
        name: master.name || "",
        time: Date.now(),
      }, !!original);
    }
    if (current()) changed(tabId);
    return;
  }

  // Media playlist: length, container, live or encrypted.
  let duration = 0, pendingSeconds = 0, gap = false, gaps = 0;
  let initBytes = 0, segmentBytes = 0, nextRange = null;
  let activeMap, usedMap, boundary = false, sections = 0, partial = false, firstBoundary = false;
  let hasSegments = false, trailingSeconds = 0, skipped = false;
  const previous = liveHeaders.get(master);
  const parts = tabSet(segmentFiles, tabId);
  for (let i = 0; i < lines.length; i++) {
    const l = lines[i];
    const m = /^#EXTINF:([\d.]+)/.exec(l);
    if (m) pendingSeconds = Number(m[1]);
    if (l === "#EXT-X-GAP") gap = true;
    if (l.startsWith("#EXT-X-BYTERANGE:")) nextRange = byteRangeLength(l.slice(17).trim());
    if (l === "#EXT-X-DISCONTINUITY") boundary = true;
    if (l.startsWith("#EXT-X-SKIP:")) skipped = true;
    const chunk = l.startsWith("#EXT-X-PART:");
    if (chunk) {
      partial = true;
      const seconds = Number(attr(l.slice(12), "DURATION"));
      if (seconds > 0 && seconds <= 600) trailingSeconds += seconds;
    }
    const map = l.startsWith("#EXT-X-MAP:") && attr(l.slice(11), "URI");
    const uri = map || (chunk ? attr(l.slice(12), "URI") : l && !l.startsWith("#") ? l : "");
    if (uri || chunk) {
      // Only a map followed by a segment is used. Repeated declarations
      // don't add bytes unless a discontinuity starts a fresh section.
      if (map) {
        const spec = attr(l.slice(11), "BYTERANGE");
        activeMap = { url: mediaAddress(map, base) || map, spec };
      } else if (gap && !chunk) {
        gaps++;
        gap = partial = false;
        pendingSeconds = trailingSeconds = 0;
        nextRange = null;
      } else {
        if (!sections && boundary) firstBoundary = true;
        if (activeMap && (boundary || activeMap.url !== usedMap?.url || activeMap.spec !== usedMap?.spec)) {
          const length = byteRangeLength(activeMap.spec);
          initBytes = initBytes !== null && length ? initBytes + length : null;
          sections++;
          usedMap = activeMap;
        } else if (!activeMap && !sections) sections++;
        boundary = false;
        // Complete segments replace their parts. Never count both.
        if (!chunk) {
          hasSegments = true;
          duration += pendingSeconds;
          pendingSeconds = 0;
          partial = false;
          trailingSeconds = 0;
          segmentBytes = segmentBytes !== null && nextRange ? segmentBytes + nextRange : null;
          nextRange = null;
        }
      }
      const part = mediaAddress(uri, base);
      if (part) parts.add(withoutQuery(part));
    }
  }
  const fmp4 = lines.some((l) => l.startsWith("#EXT-X-MAP:"));
  // AES-128 with a plain key file is fine; SAMPLE-AES and key systems (FairPlay, Widevine) are DRM.
  const encrypted = lines.some((l) => {
    if (!l.startsWith("#EXT-X-KEY:")) return false;
    const method = attr(l.slice(11), "METHOD").toUpperCase();
    const format = attr(l.slice(11), "KEYFORMAT") || "identity";
    return method !== "NONE" && !(method === "AES-128" && format === "identity");
  });
  const live = !lines.includes("#EXT-X-ENDLIST") && !lines.includes("#EXT-X-PLAYLIST-TYPE:VOD");
  const list = media.get(tabId) || [];
  const item = list.find((m) => m.key === key);
  if (!item) return;
  const hlsDrm = encrypted ? drmFromHls(text) : null;
  if (hlsDrm) item.drm = { ...(item.drm || {}), ...hlsDrm };
  item.duration = live ? null : duration + trailingSeconds;
  item.rangeBytes = !live && !partial && segmentBytes && initBytes !== null ? validBytes(initBytes + segmentBytes) : null;
  const seq = /^#EXT-X-MEDIA-SEQUENCE:(\d+)/m.exec(text);
  if (seq) item.hlsSequence = +seq[1];
  if (sections > 1 || previous && usedMap && (firstBoundary || previous.url !== usedMap.url ||
      previous.spec !== usedMap.spec || lines.includes("#KLIPPO-MAP-CHANGED"))) item.hlsSections = true;
  if (live && usedMap) liveHeaders.set(item, usedMap);
  item.hlsPartsOnly = skipped || partial && (!hasSegments || !live);
  item.hlsGaps = gaps > 0;
  if (item.hlsGaps && !live && !hasSegments && !partial) item.unsupported = "This playlist has no available video segments.";
  if ((item.hlsSections || item.hlsPartsOnly || item.hlsGaps) && !encrypted) {
    await loadConfig(false);
    if (!current()) return;
  }
  item.live = live;
  item.encrypted = !!item.encrypted || encrypted;
  item.fmp4 = fmp4;
  markAudio(tabId, item);
  if (item.parent && !item.audioOnly && live) {
    for (const sibling of list) {
      if (sibling.parent === item.parent && !sibling.audioOnly && !sibling.duration) sibling.live = true;
    }
  }
  // Only video renditions share timing and container hints. Alternate audio
  // can end at a different time or be fragmented MP4 alongside TS video.
  if (item.parent && !item.audioOnly && !live) {
    for (const sibling of list) {
      if (sibling.parent !== item.parent || sibling.audioOnly || sibling.live) continue;
      if (!sibling.duration) sibling.duration = duration;
      if (sibling.fmp4 === undefined) sibling.fmp4 = fmp4;
    }
  }
  changed(tabId);
}

function xmlAttr(attrs, key) {
  const m = new RegExp(`(?:^|\\s)(?:\\w+:)?${key}\\s*=\\s*(?:"([^"]*)"|'([^']*)')`).exec(attrs);
  return m ? (m[1] ?? m[2]) : "";
}

/** ISO 8601 duration (PT1H2M3.5S) in seconds. */
function isoSeconds(text) {
  const m = /P(?:(\d+(?:\.\d+)?)D)?(?:T(?:(\d+(?:\.\d+)?)H)?(?:(\d+(?:\.\d+)?)M)?(?:(\d+(?:\.\d+)?)S)?)?/.exec(text || "");
  if (!m) return 0;
  return (+m[1] || 0) * 86400 + (+m[2] || 0) * 3600 + (+m[3] || 0) * 60 + (+m[4] || 0);
}

// Match the desktop's language codes, e.g. "de" for "deu", and English names.
// Same priorities as tracks::choose_audio in the desktop app.
function languageScore(lang, wanted, name = "") {
  const tag = (lang || "").toLowerCase().replaceAll("_", "-");
  if (!wanted) return 0;
  if (tag && tag === wanted.replaceAll("_", "-")) return 3;
  const nameMatch = wanted.length >= 3 && name?.toLowerCase().startsWith(wanted) ? 1 : 0;
  if (!tag || wanted.includes("-")) return nameMatch;
  try {
    const primary = new Intl.Locale(tag).language;
    if (wanted.length <= 3 && primary === new Intl.Locale(wanted).language) return 2;
    if (wanted.length >= 3 && new Intl.DisplayNames(["en"], { type: "language" }).of(primary).toLowerCase().startsWith(wanted)) return 1;
  } catch (e) {
    if (tag.split("-")[0] === wanted) return 2;
  }
  return nameMatch;
}

function hlsRole(name, characteristics) {
  if (/(?:^|,)\s*public\.accessibility\.describes-video\s*(?:,|$)/i.test(characteristics || "") ||
      /\b(?:audio[- ]?description|descriptive audio|described video|audio described)\b/i.test(name || "") ||
      /(?:^|\s|\()AD(?:\)|$)/.test(name || "")) return "description";
  return /\bcommentary\b/i.test(name || "") ? "commentary" : "";
}

function preferredAudio(tracks, languages = hostConfig.audioLanguages || [], fallback = true) {
  // Match language first, then prefer the regular soundtrack within
  // that language. Explicit requests such as en:description win.
  for (const wanted of fallback ? [...languages, ""] : languages) {
    const [lang, role] = wanted.toLowerCase().split(":");
    let best, score = 0;
    for (const t of tracks) {
      if (role !== undefined && (role === "main" ? t.role : (t.role || "") !== role)) continue;
      const fit = wanted ? languageScore(t.lang, lang, t.name) : 1;
      if (!fit) continue;
      const rank = (t.role ? 0 : 10) + fit * 2 + (t.isDefault ? 1 : 0);
      if (rank > score) { best = t; score = rank; }
    }
    if (best) return best;
  }
}

function audioLabel(track, index) {
  let label = videoLabel(track.name, 80);
  if (!label && track.lang && track.lang !== "und") {
    try { label = new Intl.DisplayNames(["en"], { type: "language" }).of(track.lang.replaceAll("_", "-")); }
    catch { label = videoLabel(track.lang, 48); }
  }
  if (!label) label = "Audio " + (index + 1);
  const role = videoLabel(track.role, 48);
  if (role && role !== "main" && !label.toLowerCase().includes(role)) {
    label += " · " + (role === "description" ? "Audio description" : role.replaceAll("-", " "));
  }
  return label;
}

// Match Mpd::choose even when a preferred language has several mixes.
function chooseDashAudio(audios, languages = hostConfig.audioLanguages || []) {
  const mix = r => r.role === "main" ? 3 : !r.role ? 2 :
    /^(?:commentary|description|descriptive|enhanced-audio-intelligibility)$/.test(r.role) ? 0 : 1;
  const good = r => /^(?:mp4a|opus)/.test(r.codecs);
  function best(wanted) {
    const [lang, role] = wanted ? wanted.toLowerCase().split(":") : [];
    let selected, score = 0;
    for (const audio of audios) {
      if (role !== undefined && audio.role !== role) continue;
      const fit = wanted ? languageScore(audio.lang || "und", lang) : 1;
      if (!fit) continue;
      if (!selected || (mix(audio) - mix(selected) || fit - score || good(audio) - good(selected) ||
          audio.bandwidth - selected.bandwidth) > 0) {
        selected = audio;
        score = fit;
      }
    }
    return selected;
  }
  for (const wanted of languages) {
    const chosen = wanted && best(wanted);
    if (chosen) return chosen;
  }
  return best();
}

// Older desktop builds break a language tie on bitrate alone. Pin only
// ambiguous mixes, in the same fragment syntax as the desktop picker.
function dashDownloadUrl(item, tabId, override) {
  if (item.kind !== "dash" || !item.parent) return item.url;
  const parent = media.get(tabId)?.find(m => m.key === item.parent);
  const choices = parent?.dashAudio?.[item.container];
  if (!choices?.length || /(?:^|&)audio=/.test(item.url.split("#")[1] || "")) return item.url;
  const selected = override || chooseDashAudio(choices, audioLanguages(tabId));
  if (!selected || !override && !choices.some(t => t.role !== selected.role)) return item.url;
  const lang = selected.lang || "und", role = selected.role || "";
  if (!/^[a-z0-9_-]{1,48}$/i.test(lang) || !/^[a-z0-9_-]{0,64}$/i.test(role)) return item.url;
  return item.url + (item.url.includes("#") ? "&" : "#") + "audio=" + lang + ":" + role;
}

/** Keep the best bitrate for each camera, encoding and container, with its audio. */
async function inspectManifest(tabId, key, original) {
  const source = original || await readManifest(tabId, key);
  if (!source?.current()) return;
  const { entry: manifest, current } = source;
  const previousAudio = manifest.dashAudio;
  delete manifest.dashAudio;
  const smooth = /<(?:\w+:)?SmoothStreamingMedia\b/.test(source.text.slice(0, 2048));
  const text = smooth ? smoothManifest(source.text) : source.text;
  if (smooth) {
    manifest.smooth = manifest.needsCaptureFormats = true;
    delete manifest.unverified;
    if (!text) {
      manifest.unsupported = "This Smooth Streaming format needs H.264 video and compatible AAC audio.";
      changed(tabId);
      return;
    }
  }
  if (!/<(\w+:)?MPD[\s>]/.test(text)) return;
  const mpd = /<(?:\w+:)?MPD\b([^>]*)>/.exec(text);
  const periods = dashPeriods(text, mpd?.[1]);
  const live = xmlAttr(mpd?.[1], "type").toLowerCase() === "dynamic";
  const duration = live ? 0 : isoSeconds(xmlAttr(mpd?.[1], "mediaPresentationDuration")) ||
    (periods.every(p => p.seconds > 0) ? periods.reduce((sum, p) => sum + p.seconds, 0) : 0);
  const drm = /<(\w+:)?ContentProtection[\s>/]/.test(text);
  const drmInfo = drm ? drmFromDash(text) : null;
  if (!drm && (live || periods.length > 1)) {
    await loadConfig(false);
    if (!current()) return;
    manifest.live = live;
    manifest.duration = duration;
    manifest.requiresDash = true;
    manifest.multiLive = live && periods.length > 1;
    if (hostConfig.build < DASH_CAPTURE_BUILD) {
      manifest.unsupported = live ? "Live DASH needs an updated Klippo desktop app." :
        "Update Klippo on this PC to save every section of this video.";
    } else if (live && periods.length > 1 && hostConfig.build < ADVANCED_LIVE_BUILD) {
      manifest.unsupported = "Update Klippo on this PC to record multiple live DASH periods.";
    } else if (live && periods.some(p => p.invalidBoundary)) {
      manifest.unsupported = "The live DASH periods have a missing or overlapping boundary.";
    } else if (live && (!periods.length || periods.some(p => !/<(?:\w+:)?(?:SegmentTemplate|SegmentList)\b/.test(p.text)))) {
      manifest.unsupported = "Every live DASH period needs a timed segment list or template.";
    }
    if (manifest.unsupported) {
      changed(tabId);
      return;
    }
  }
  const reps = periods.length ? commonDashTracks(periods) : [];
  if (!drm && (!periods.length || periods.length > 1 && !reps.some(r => r.height || r.mime.startsWith("video/")))) {
    manifest.unsupported = "No compatible tracks span all DASH periods.";
    changed(tabId);
    return;
  }
  if (drm) {
    manifest.encrypted = true;
    if (drmInfo) manifest.drm = drmInfo;
    changed(tabId);
  }
  const isVideo = r => r.mime.startsWith("video/") || r.height > 0;
  const filtered = dashPreview(text) || /\bmimeType\s*=\s*["']image\//i.test(text);
  if (!drm && filtered && !reps.some(isVideo)) {
    manifest.previewPlaylist = manifest.hidden = true;
    changed(tabId);
    return;
  }
  delete manifest.previewPlaylist;
  manifest.inferredAudio = reps.some(r => r.inferredAudio);
  const needsCaptureFormats = smooth || filtered || manifest.inferredAudio;
  const isMp4 = r => !r.mime || r.mime.endsWith("/mp4");
  const isWebm = r => r.mime.endsWith("/webm");
  const hasMp4 = reps.some(r => isVideo(r) && isMp4(r));
  const hasMp4Audio = reps.some(r => r.mime === "audio/mp4");
  const views = new Set(reps.filter(isVideo).map(r => r.view));
  const cameras = [...views].some(Boolean);
  manifest.hasViews = cameras;
  const bounded = /<(?:\w+:)?SegmentTemplate\b[^>]*\sendNumber\s*=/.test(text);
  const mirrors = /<\/(?:\w+:)?BaseURL>\s*<(?:\w+:)?BaseURL\b|<BaseURL\/>\s*<BaseURL\/>/.test(text);
  const advanced = views.size > 1 || bounded || mirrors;
  const groups = new Map();
  for (const v of reps.filter(isVideo)) {
    const key = JSON.stringify([v.height, v.view, isWebm(v)]);
    if (!groups.has(key)) groups.set(key, new Set());
    groups.get(key).add(dashEncoding(v));
  }
  const precise = [...groups.values()].some(group => group.size > 1) || reps.some(v => v.inferredVideo);
  if (precise || needsCaptureFormats || advanced || hasMp4 && reps.some(r => isVideo(r) && isWebm(r))) await loadConfig(false);
  if (!current()) return;
  const audioGroups = {};
  let remaining = MAX_ITEMS - 1;
  for (const container of ["mp4", "webm"]) {
    const family = container === "webm" ? isWebm : isMp4;
    const videos = reps.filter(r => isVideo(r) && family(r));
    if (!videos.length) continue;
    let audios = reps.filter(r => r.mime.startsWith("audio/") && family(r));
    // Older hosts do not recognize the container selection. A WebM
    // alternative must also preserve sound when the MP4 offers audio.
    if (container === "webm" && hasMp4 && (!hostConfig.build || (hasMp4Audio && !audios.length))) continue;
    const mixed = !audios.length && reps.some(r => /^audio\/(webm|mp4)$/.test(r.mime));
    if (mixed) {
      audios = reps.filter(r => /^audio\/(webm|mp4)$/.test(r.mime));
      await loadConfig(false);
      if (!current()) return;
    }
    if (audios.length > 1) {
      await loadAudioPreferences(tabId);
      audioGroups[container] = sameTracks(previousAudio?.[container], audios);
    }
    const audio = chooseDashAudio(audios, audioLanguages(tabId));
    const best = new Map(), legacy = new Map();
    for (const v of videos) {
      const fallback = JSON.stringify([v.height, v.view]);
      if (!legacy.has(fallback) || legacy.get(fallback).bandwidth < v.bandwidth) legacy.set(fallback, v);
      const selection = JSON.stringify([v.view, dashEncoding(v)]);
      if (!best.has(selection) || best.get(selection).bandwidth < v.bandwidth) best.set(selection, v);
    }
    if (!current()) return;
    manifest.hidden = true;
    manifest.dashAudio = audioGroups;
    for (const v of [...best.values()].sort((a, b) => b.height - a.height || b.bandwidth - a.bandwidth).slice(0, remaining)) {
      if (!current()) return;
      remaining--;
      const short = v.width && v.height ? Math.min(v.width, v.height) : v.height;
      const multiple = groups.get(JSON.stringify([v.height, v.view, isWebm(v)])).size > 1;
      // Previous desktop builds can select only the highest bitrate at
      // this height. Keep that choice usable and gate other encodings.
      const exact = multiple && (hostConfig.build >= DASH_ENCODING_BUILD ||
        legacy.get(JSON.stringify([v.height, v.view])) !== v);
      const url = key + "#height=" + v.height + (container === "webm" ? "&format=webm" : "") +
        (cameras ? "&" + new URLSearchParams({ view: v.view }) : "") +
        (exact ? "&encoding=" + dashEncoding(v) : "");
      storeMedia(tabId, {
        key: url, url, kind: "dash", mime: "application/dash+xml", container,
        quality: short ? short + "p" : "",
        angle: v.angle || (cameras ? "Main camera" : ""),
        smooth, advancedDash: advanced, needsCaptureFormats: needsCaptureFormats || mixed, mixed,
        codec: codecName(v.codecs),
        fps: v.fps, range: videoRange(v.codecs, v.transfer),
        needsEncoding: exact || v.inferredVideo,
        videoBandwidth: v.bandwidth,
        bandwidth: v.bandwidth && (!audio || audio.bandwidth) ? v.bandwidth + (audio ? audio.bandwidth : 0) : 0,
        duration: duration || null,
        live, requiresDash: exact || v.inferredVideo || mixed || needsCaptureFormats || advanced || !!manifest.requiresDash, multiLive: live && periods.length > 1,
        withAudio: !!audio,
        encrypted: drm,
        ...(drmInfo && { drm: drmInfo }),
        parent: key,
        referer: manifest?.referer || "",
        name: manifest?.name || "",
        time: Date.now(),
      });
    }
  }
}

function mediaFrames(frameId) {
  return Number.isInteger(frameId) && frameId >= 0 ? { frames: [frameId] } : {};
}

async function addMedia(tabId, item, skipInspection = false) {
  await restored;
  storeMedia(tabId, item, skipInspection);
}

// A playlist and its children must share one revision while they are
// inserted. Use only once the session has finished restoring.
function storeMedia(tabId, item, skipInspection = false) {
  markAudio(tabId, item);
  const list = media.get(tabId) || [];
  const existing = list.find((m) => m.key === item.key);
  if (!existing) {
    if (item.parent) replaced.get(tabId)?.delete(item.key);
    else if (staleLink(tabId, item.key, item.frames?.[0])) return;
    replaceSignedLink(tabId, list, item);
  }
  // A player asks for the same file many times (one part at a time): tell the
  // page only about a real change.
  let fresh = !existing;
  if (existing) {
    for (const [k, v] of Object.entries(item)) {
      if (k === "unverified") continue; // A repeat response cannot invalidate a verified stream.
      if (k === "frames" && existing.frames) {
        if (!existing.frames.includes(v[0])) {
          existing.frames = [...existing.frames.slice(-15), v[0]];
          fresh = true;
        }
        continue;
      }
      if (v !== null && v !== undefined && v !== "" && k !== "time" && existing[k] !== v) {
        existing[k] = v;
        fresh = true;
      }
    }
  } else {
    list.push(item);
    while (list.length > MAX_ITEMS) list.shift();
  }
  media.set(tabId, list);
  if (fresh) changed(tabId);
  if (skipInspection || pendingPlaylists.get(tabId)?.has(item.key)) return;
  // The picture size, the codecs and the length of a new file.
  if (!existing && item.kind === "file") learnDetails(tabId, item);
  // Qualities from a master playlist are read only when the player loads them.
  if (item.kind === "hls" && (!item.parent || item.audioOnly)) inspectPlaylist(tabId, item.key);
  if (item.kind === "dash" && !item.parent) inspectManifest(tabId, item.key);
}

// ---------------------------------------------------------------------------
// Details of media files: media_head.js reads the picture size, the codecs and
// the length from the first bytes of the file (one to five small requests).
// ---------------------------------------------------------------------------

/** Address (with "private|" for a private window) -> promise of its details, or of null. */
const fileDetails = new Map();
const MAX_FILE_DETAILS = 200;
const DETAILS_PARALLEL = 3;
const DETAILS_TIMEOUT_MS = 15000;
const detailsQueue = [];
let detailsRunning = 0;

/** `length` bytes of `url` from `offset`, and the size of the file; null when the server refuses. */
async function readRange(url, offset, length, incognito) {
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), DETAILS_TIMEOUT_MS);
  try {
    const resp = await fetch(url, {
      headers: { Range: `bytes=${offset}-${offset + length - 1}` },
      // A file of a private window must not get the cookies of the normal windows.
      credentials: incognito ? "omit" : "include",
      cache: "no-store",
      signal: controller.signal,
    });
    const whole = resp.status === 200; // the server ignores the range and sends the whole file
    if (!resp.body || !(resp.status === 206 || (whole && offset === 0))) return null;
    const size = responseSize(resp.status, resp.headers.get("content-range"), resp.headers.get("content-length"), resp.headers.get("content-encoding"), hasRangeParams(url));
    // Take `length` bytes and stop, also when the server sends the whole file.
    const bytes = new Uint8Array(length);
    let got = 0;
    const reader = resp.body.getReader();
    while (got < length) {
      const { done, value } = await reader.read();
      if (done) break;
      const take = Math.min(value.length, length - got);
      bytes.set(value.subarray(0, take), got);
      got += take;
    }
    reader.cancel().catch(() => {});
    return { bytes: bytes.subarray(0, got), size, complete: whole && got < length };
  } catch (e) {
    return null; // the server wants the page's referrer or cookies, or the network failed
  } finally {
    clearTimeout(timer);
  }
}

/** The details of the file at `url` (read once; later calls get the same promise). */
function detailsOf(url, incognito) {
  const id = (incognito ? "private|" : "") + url;
  if (!fileDetails.has(id)) {
    const head = globalThis.KlippoMediaHead;
    const job = (async () => {
      if (!head) return null;
      const start = await readRange(url, 0, head.HEAD_BYTES, incognito);
      if (!start) return null;
      const read = async (offset) => {
        const more = await readRange(url, offset, head.HEAD_BYTES, incognito);
        return more && more.bytes;
      };
      const extent = start.complete ? start.bytes.length : start.size;
      const details = await head.mediaHeadDetails(start.bytes, read, extent);
      if (!details && start.bytes.length) {
        const prefix = new TextDecoder().decode(start.bytes.subarray(0, 512)).trimStart();
        // A short, complete response cannot contain a movie index later.
        // A partial range still can, so leave an inconclusive probe alone.
        if (start.complete && (legacyMovie(start.bytes) || String.fromCharCode(...start.bytes.subarray(4, 8)) === "ftyp")) {
          return { message: true };
        }
        if (!/[\x00-\x08\x0e-\x1f\ufffd]/.test(prefix) && /^(?:<!doctype html|<html|<error|\{\s*"|\[\s*\{)|\b(?:no longer active|access denied|expired|forbidden|unauthorized|sign in|log in|too many requests|not found|server error|invalid token)\b/i.test(prefix)) {
          return { message: true };
        }
      }
      return { ...(details || {}), size: start.size };
    })().catch(() => null);
    fileDetails.set(id, job);
    while (fileDetails.size > MAX_FILE_DETAILS) fileDetails.delete(fileDetails.keys().next().value);
  }
  return fileDetails.get(id);
}

// Hold a split-file selection until we know whether candidate tracks belong
// together. Never let a later or larger audio file win by size alone.
const trackProbes = new WeakMap();

function learnDetails(tabId, item) {
  const job = { tabId, key: item.key };
  trackProbes.set(item, new Promise(resolve => {
    job.done = () => {
      trackProbes.delete(item);
      resolve();
    };
  }));
  detailsQueue.push(job);
  pumpDetails();
}

function pumpDetails() {
  while (detailsRunning < DETAILS_PARALLEL && detailsQueue.length) {
    const { tabId, key, done } = detailsQueue.shift();
    detailsRunning++;
    applyDetails(tabId, key)
      .catch(() => {})
      .finally(() => {
        done?.();
        detailsRunning--;
        pumpDetails();
      });
  }
}

/** Reads a file's details and puts them into its entry. */
async function applyDetails(tabId, key) {
  const find = () => (media.get(tabId) || []).find((m) => m.key === key);
  const item = find();
  if (!item || item.kind !== "file") return;
  const d = await detailsOf(item.url, await isIncognitoTab(tabId));
  const m = find(); // the list can change while the file is read
  if (!d || m !== item || m.kind !== "file") return;
  if (d.message && !isAudioFile(m)) {
    m.unsupported = "This link returned a message. Refresh the page and play the video again.";
    changed(tabId);
    return;
  }
  if (d.segment) m.hidden = true; // a part of an HLS or DASH stream, not a whole file
  if (d.size) m.size = d.size;
  const short = d.width && d.height ? Math.min(d.width, d.height) : 0;
  if (short) {
    m.quality = `${short}p`; // the short side: a portrait 720x1280 video is "720p"
    m.resolution = `${d.width}x${d.height}`;
  }
  const codec = d.hasVideo ? d.videoCodec : d.audioCodec;
  if (codec) m.codec = codec;
  if (d.duration) m.duration = d.duration;
  if (typeof d.hasVideo === "boolean") m.hasVideo = d.hasVideo;
  if (typeof d.hasAudio === "boolean") m.hasAudio = d.hasAudio;
  if (d.hasVideo === false && d.hasAudio) m.audioFile = true;
  if (d.encrypted) m.encrypted = true;
  // Filter small background previews. Actual media elements use the panel's
  // configured minimum size. Container fragments stay hidden in either case.
  if (!m.instagram && m.size && m.size < (isAudioFile(m) ? MIN_AUDIO_SIZE : MIN_FILE_SIZE)) m.preview = true;
  changed(tabId);
}

// Match the desktop's binary units, decimal precision and rounding at ties.
const byteFormats = [0, 1, 2].map(digits => new Intl.NumberFormat("en-US", {
  minimumFractionDigits: digits, maximumFractionDigits: digits, useGrouping: false, roundingMode: "halfEven",
}));

function formatBytes(n) {
  if (!n) return "";
  const units = ["B", "KB", "MB", "GB", "TB"];
  let i = 0;
  while (n >= 1024 && i < units.length - 1) {
    n /= 1024;
    i++;
  }
  return `${byteFormats[Math.min(i, 2)].format(n)} ${units[i]}`;
}

function formatDuration(s) {
  s = Math.round(s);
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const sec = String(s % 60).padStart(2, "0");
  return h ? `${h}:${String(m).padStart(2, "0")}:${sec}` : `${m}:${sec}`;
}

function formatName(item) {
  if (item.smooth) return "Smooth Streaming";
  if (item.kind === "hls") return "HLS";
  if (item.kind === "dash" && item.mixed) return "DASH · MKV (FFmpeg)";
  if (item.kind === "dash") return item.container === "webm" ? "DASH · WebM" : item.container === "mp4" ? "DASH · MP4" : "DASH";
  const ext = MEDIA_EXTS[extOf(item.url)] ? extOf(item.url) : MIME_EXTS[item.mime] || item.mime.split("/")[1] || "";
  return ext.toUpperCase();
}

/** The file type named in the "Download panels" settings ("mp4", "m3u8", ...). */
function panelType(item) {
  if (item.kind === "hls") return "m3u8";
  if (item.kind === "dash") return "mpd";
  const ext = extOf(item.url);
  if (MEDIA_EXTS[ext]) return ext;
  return (MIME_EXTS[item.mime] || (item.mime || "").split("/")[1] || "").toLowerCase();
}

function fileName(url) {
  try {
    return decodeURIComponent(new URL(url).pathname.split("/").pop() || "");
  } catch (e) {
    return "";
  }
}

function isAudioFile(m) {
  if (m.kind !== "file" || m.hasVideo === true) return false;
  return !!m.audioFile || (m.mime || "").startsWith("audio/") || (m.instagram ? m.igAudio : AUDIO_NAME.test(fileName(m.url)));
}

function sameReel(a, b) {
  if (!a.instagram || !b.instagram) return false;
  if (a.igAsset && b.igAsset && a.igAsset !== b.igAsset) return false;
  if (a.igVideo && b.igVideo && a.igVideo !== b.igVideo) return false;
  return !!((a.igAsset && b.igAsset) || (a.igVideo && b.igVideo));
}

function sameTrackFolder(a, b) {
  if (a.frames?.length && b.frames?.length && !a.frames.some(id => b.frames.includes(id))) return false;
  const folder = u => withoutQuery(u).slice(0, withoutQuery(u).lastIndexOf("/") + 1);
  return !a.instagram && !b.instagram && folder(a.url) === folder(b.url);
}

// Compare identifiers for the asset, never the CDN signature, expiry,
// language, quality or track ID. Repeated, conflicting IDs are ambiguous.
function assetIds(url) {
  const ids = new Map();
  try {
    for (const [name, value] of new URL(url).searchParams) {
      const field = name.toLowerCase().replace(/[-_]/g, "");
      const match = /^(lesson|asset|video|episode|clip|movie|content|media|reel|lecture|chapter|post|recording|course|module|entry|object|resource|file|event|sessionvideo|presentation|webinar|broadcast|stream)(?:id|uuid)?$/.exec(field);
      if (!value || !match && field !== "id" && field !== "v") continue;
      const key = match?.[1] || field;
      ids.set(key, ids.has(key) && ids.get(key) !== value ? null : value);
    }
  } catch {}
  return ids;
}

function compatibleIds(ids, url) {
  const other = assetIds(url);
  for (const [key, value] of other) {
    if (!value || ids.has(key) && ids.get(key) !== value) return false;
  }
  return true;
}

function trackStem(url) {
  // Keep asset numbers and IDs. Strip only conventional rendition suffixes.
  return fileName(url).toLowerCase().replace(/\.[a-z0-9]{1,5}$/, "")
    .replace(/(?:^|[-_.])(?:video|audio|dash|aac|opus|avc|h264|\d{2,4}[pk])(?=[-_.]|$)/g, "")
    .replace(/[-_.]+$/, "");
}

function pairedAudio(tabId, item) {
  if (item.kind !== "file" || !(item.mime || "").startsWith("video/") || isAudioFile(item)) return null;
  if (item.hasAudio === true) return null;
  if (item.instagram && item.hasAudio !== false && !item.igDash) return null;
  const all = media.get(tabId) || [];
  const compatible = m => !m.hidden && !m.encrypted && m.kind === "file" &&
    (!item.duration || !m.duration || Math.abs(item.duration - m.duration) <= 1);
  const ids = item.instagram ? new Map() : assetIds(item.url);
  if (Array.from(ids.values()).includes(null)) return null;
  const audios = all.filter(m => {
    if (!compatible(m) || m.hasAudio === false || !isAudioFile(m)) return false;
    if (item.instagram) return sameReel(item, m);
    if (!sameTrackFolder(item, m) || !compatibleIds(ids, m.url)) return false;
    return /webm/.test(item.mime) === /webm/.test(m.mime || "");
  });
  if (item.instagram) return audios.sort((a, b) => (b.size || 0) - (a.size || 0))[0] || null;
  if (!audios.length || item.hasAudio !== false) return null;
  const stem = trackStem(item.url);
  const named = stem && audios.filter(m => trackStem(m.url) === stem);
  const options = named?.length ? named : audios;
  if (options.length !== 1) return null;
  const audio = options[0];
  const audioStem = trackStem(audio.url);
  // Matching lengths alone do not override two different asset names.
  // Generic labels such as track.m4a are common on single-video CDNs.
  if (!named?.length && stem && audioStem && !/^(?:track|sound|main|default|original|stereo)$/.test(audioStem)) return null;
  const audioIds = assetIds(audio.url);
  const other = all.some(m => {
    if (m === item || !compatible(m) || !sameTrackFolder(m, item) || isAudioFile(m) || m.hasAudio === true) return false;
    // An explicit lesson ID can rule out a competing player. The same
    // filename alone cannot make different lesson IDs share one track.
    if (!compatibleIds(audioIds, m.url)) return false;
    const sameName = stem && trackStem(m.url) === stem;
    if (sameName) return !compatibleIds(ids, m.url);
    return !named?.length;
  });
  return other ? null : audio;
}

function instagramVideoOnly(item, audioUrl) {
  return item.instagram && !isAudioFile(item) && !audioUrl && !item.hasAudio && (item.hasAudio === false || item.igDash);
}

async function tracksReady(tabId, item) {
  const candidates = (media.get(tabId) || []).filter(m =>
    m.kind === "file" && (m === item || sameReel(m, item) || sameTrackFolder(m, item)));
  if (!item.instagram && candidates.length < 2 && !item.element) return true;
  const pending = candidates.map(m => trackProbes.get(m)).filter(Boolean);
  if (!pending.length) return true;
  let timer;
  try {
    return await Promise.race([
      Promise.all(pending).then(() => true),
      new Promise(resolve => { timer = setTimeout(() => resolve(false), 2500); }),
    ]);
  } finally {
    clearTimeout(timer);
  }
}

function estimatedSizeText(bytes) {
  return bytes ? "~" + formatBytes(bytes) + " to download" : "Size unknown";
}

function combinedSize(video, audio) {
  return validBytes(video) && validBytes(audio) ? validBytes(video + audio) : null;
}

function bitrateSize(rate, seconds) {
  return rate > 0 && seconds > 0 ? validBytes(Math.round((rate * seconds) / 8)) : null;
}

// Use the same tracks and byte count for the panel, popup and native request.
// A stream may be remuxed, so even a complete sum of its input bytes is an estimate.
function mediaSize(item, tabId, override) {
  const parent = item.parent && media.get(tabId)?.find(m => m.key === item.parent);
  const choices = parent?.audioGroups?.[item.audioGroup];
  const preferred = Array.isArray(choices) && (override || preferredAudio(choices, audioLanguages(tabId)) || choices[0]);
  const audioUrl = preferred ? preferred.url : item.audioUrl || pairedAudio(tabId, item)?.url || "";
  if (item.live) return { bytes: null, estimated: true, audioUrl };
  const audio = audioUrl && (media.get(tabId) || []).find(m => m.url === audioUrl);
  let bytes;
  if (item.kind === "file") {
    bytes = item.size || item.sizeHint || null;
    if (audioUrl) bytes = combinedSize(bytes, audio?.size || audio?.sizeHint);
  } else if (item.kind === "hls") {
    // BANDWIDTH is the peak. AVERAGE-BANDWIDTH already covers the audio group.
    const ranges = audioUrl ? combinedSize(item.rangeBytes, audio?.rangeBytes) : item.rangeBytes;
    bytes = ranges || bitrateSize(item.averageBandwidth, item.duration);
  } else if (parent?.dashAudio?.[item.container]?.length) {
    const track = override || chooseDashAudio(parent.dashAudio[item.container], audioLanguages(tabId));
    bytes = bitrateSize(combinedSize(item.videoBandwidth, track?.bandwidth), item.duration);
  } else {
    bytes = bitrateSize(item.bandwidth, item.duration);
  }
  return { bytes, estimated: item.kind !== "file" || !!audioUrl || !item.size, audioUrl };
}

function streamUpdateReason(item, tabId, audioUrl) {
  if (audioUrl && item.kind === "hls" && media.get(tabId)?.some(a => a.key === audioUrl && (a.encrypted || a.unsupported || a.previewPlaylist))) {
    return "This audio track is protected or unavailable. Choose another track.";
  }
  if (item.inlineAudio) {
    const audio = media.get(tabId)?.find(a => a.key === audioUrl);
    if (!audio || audio.encrypted || audio.unsupported || audio.previewPlaylist || !audio.audioOnly ||
        audio.kind !== item.kind || item.kind === "file" && (!audio.hasAudio || audio.hasVideo !== false)) {
      return item.kind === "file" ? "The separate audio file is unavailable. Refresh the player and check again." :
        "The separate audio playlist is unavailable. Refresh the player and check again.";
    }
  }
  if (item.needsEncoding && hostConfig.build < DASH_ENCODING_BUILD) {
    return "Update Klippo on this PC to save this DASH video encoding.";
  }
  if (hostConfig.build < CAPTURE_FORMATS_BUILD && item.needsCaptureFormats) {
    return "Update Klippo on this PC to save this stream with the selected tracks.";
  }
  if (hostConfig.build >= TRACK_SELECTION_BUILD) return "";
  if (item.advancedDash) return "Update Klippo on this PC to save the selected DASH stream.";
  if (item.kind !== "hls") return "";
  const audio = audioUrl && media.get(tabId)?.find(a => a.url === audioUrl);
  if (item.hlsGaps || audio?.hlsGaps) return "Update Klippo on this PC to skip unavailable HLS segments.";
  if (hostConfig.build >= ADVANCED_LIVE_BUILD) return "";
  if (item.hlsPartsOnly || audio?.hlsPartsOnly) return "Update Klippo on this PC to record low-latency HLS parts.";
  if (hostConfig.build < HLS_SECTIONS_BUILD && (item.hlsSections || audio?.hlsSections)) {
    return "Update Klippo on this PC to join the sections of this HLS stream.";
  }
  return "";
}

// Preserve an open menu's selection when only the live video timeline
// changes. Changing a URL, role, language, order or bitrate retires it.
function sameTracks(previous, tracks) {
  return Array.isArray(previous) && previous.length === tracks.length &&
    JSON.stringify(previous) === JSON.stringify(tracks) ? previous : tracks;
}

// IDs live only as long as their manifest objects. Never accept a URL
// or language supplied by a menu, including a menu from a retired master.
const trackIds = new WeakMap();
const trackSession = Date.now().toString(36);
let trackNumber = 0;
function trackId(track) {
  if (!trackIds.has(track)) trackIds.set(track, trackSession + "-" + ++trackNumber);
  return trackIds.get(track);
}

function audioMenu(item, tabId) {
  if (item.audioOnly || !item.parent || item.encrypted || item.unsupported) return;
  const parent = media.get(tabId)?.find(m => m.key === item.parent);
  const hls = item.kind === "hls";
  const choices = hls ? parent?.audioGroups?.[item.audioGroup] : parent?.dashAudio?.[item.container];
  if (!Array.isArray(choices) || choices.length < 2) return;
  if (!hls && /(?:^|&)audio=/.test(item.url.split("#")[1] || "")) return;
  const chosen = (hls ? preferredAudio : chooseDashAudio)(choices, audioLanguages(tabId));
  // An in-band language has no separate URL. For DASH, let the
  // desktop select the representation within the language and role.
  const groups = new Map();
  for (const track of choices) {
    if (!hls && (!/^[a-z0-9_-]{1,48}$/i.test(track.lang || "und") || !/^[a-z0-9_-]{0,64}$/i.test(track.role || ""))) continue;
    const key = hls ? track.url : (track.lang || "und") + ":" + track.role;
    if (!groups.has(key) && groups.size >= 32 && track !== chosen) continue;
    if (!groups.has(key)) groups.set(key, []);
    groups.get(key).push(track);
  }
  const tracks = Array.from(groups.values(), list => list.includes(chosen) ? chosen : hls ? list[0] : chooseDashAudio(list, []));
  if (tracks.length > 1 && tracks.includes(chosen)) return { tracks, chosen };
}

function selectedTrack(item, tabId, id) {
  return audioMenu(item, tabId)?.tracks.find(t => trackId(t) === id);
}

/** What content.js and popup.js show for an item. */
function describe(item, tabId, override) {
  const parts = [];
  const { bytes, estimated, audioUrl } = mediaSize(item, tabId, override);
  const unsupported = item.unsupported || streamUpdateReason(item, tabId, audioUrl);
  const parent = item.parent && media.get(tabId)?.find(m => m.key === item.parent);
  const requestUrl = parent?.requestUrl || item.requestUrl;
  const parents = parent?.frames;
  const frames = parents && item.frames ? [...new Set([...parents, ...item.frames])] : parents || item.frames;
  const drmStream = drmDownloadable(item);
  if (item.live) parts.push(item.encrypted && !drmStream || unsupported ? "LIVE" : "LIVE · Record");
  if (item.audioOnly || isAudioFile(item)) parts.push("Audio only");
  if (item.angle) parts.push(item.angle);
  if (item.quality || item.qualityHint) parts.push(item.quality || item.qualityHint);
  if (item.codec) parts.push(item.codec);
  if (item.fps) parts.push(item.fps / 1000 + " fps");
  if (item.range) parts.push(item.range);
  parts.push(formatName(item));
  if (!item.live && (bytes || item.kind !== "file" || audioUrl)) parts.push(estimated ? estimatedSizeText(bytes) : formatBytes(bytes));
  if (!item.live && item.duration) parts.push(formatDuration(item.duration));
  const videoOnly = instagramVideoOnly(item, audioUrl);
  if (audioUrl || item.withAudio || (item.instagram && item.hasVideo && item.hasAudio)) parts.push("with audio");
  else if (videoOnly) parts.push("video only · audio not matched");
  else if (item.noAudio || (item.hasVideo && item.hasAudio === false)) parts.push("no sound in this video");

  const menu = !override && audioMenu(item, tabId);
  const tracks = menu && menu.tracks.map((track, i) => {
    const view = describe(item, tabId, track);
    return { id: trackId(track), label: audioLabel(track, i), selected: track === menu.chosen,
      text: view.text, size: view.size, disabled: view.disabled, note: view.note };
  });
  const title = item.videoTitle || parent?.videoTitle;
  return {
    key: item.key,
    ...(tracks && { tracks }),
    ...(title && { title }),
    kind: item.kind,
    url: item.url,
    ...(item.parent && { masterUrl: item.parent }),
    ...(requestUrl && { requestUrl }),
    ...(frames && { frames }),
    text: parts.join(" · "),
    ...(item.duration && { duration: item.duration }),
    ...(item.quality && { height: parseInt(item.quality, 10) || 0 }),
    ...(isAudioFile(item) || item.audioOnly ? { audioOnly: true } : {}),
    type: panelType(item),
    size: bytes,
    disabled: (!!item.encrypted && !drmStream) || !!unsupported,
    ...(item.encrypted && { encrypted: true }),
    ...(unsupported && { unsupported: true }),
    ...(videoOnly && { videoOnly: true }),
    note: item.encrypted ? (drmStream ? "DRM-protected · Klippo decrypts with your content keys or Widevine device" : "DRM-protected stream, Klippo cannot download it") :
      videoOnly ? "Play the Reel with sound and look for “with audio”. This option saves video only." : unsupported || "",
  };
}

// Share desktop presets across a host and its www alternate.
function presetHost(address) {
  const url = webAddress(address);
  if (!url || url.username || url.password) return "";
  return url.hostname.replace(/^www\./, "").replace(/\.$/, "");
}

function sitePreset(tabId) {
  return hostConfig.sites?.get(presetHost(tabUrls.get(tabId)));
}

function audioLanguages(tabId) {
  const languages = sitePreset(tabId)?.languages?.toLowerCase().split(/[\s,;]+/).filter(Boolean);
  return languages?.length ? languages : hostConfig.audioLanguages || [];
}

// A restarted worker may see a manifest before the first tab update.
async function loadAudioPreferences(tabId) {
  await loadConfig(false);
  if (hostConfig.sites?.size && !tabUrls.has(tabId)) await tabPreferences(tabId, {});
}

async function tabPreferences(tabId, sender) {
  if (!Number.isInteger(tabId) || (sender.tab && sender.tab.id !== tabId)) return null;
  const tab = sender.tab || await api.tabs.get(tabId).catch(() => null);
  if (!tab?.url) return null;
  tabUrls.set(tabId, tab.url.split("#")[0]);
  const host = presetHost(tab.url);
  // Only extension UI can display or edit the preferences for this host.
  if (sender.tab || !host || tab.incognito || !hostConfig.build) return null;
  return { host, preset: sitePreset(tabId) || null, quality: hostConfig.quality };
}

async function savePreset(msg, sender) {
  if (sender.tab || !Number.isInteger(msg.tabId)) return { ok: false };
  const current = await tabPreferences(msg.tabId, sender);
  if (!current || current.host !== msg.host) return { ok: false, error: "The active page changed. Reopen the popup." };
  const preset = msg.preset;
  const reply = await sendToHost({ action: "site-preset", site_edit: { host: current.host, preset } });
  if (reply?.status !== "ok") return { ok: false, error: reply?.message || "Check the desktop connection." };
  if (preset) hostConfig.sites.set(current.host, preset);
  else hostConfig.sites.delete(current.host);
  for (const [id, address] of tabUrls) {
    if (presetHost(address) === current.host) changed(id);
  }
  return { ok: true, items: visibleItems(msg.tabId) };
}

// Sort qualities of one video only. Every quality stays selectable.
function preferredFirst(items, preference = hostConfig.quality, format = "Any") {
  if (items.length < 2 || !preference || (preference === "Best" && format === "Any")) return items;
  const cap = { UltraHd: 2160, FullHd: 1080, Hd: 720 }[preference] || Infinity;
  function score(item) {
    if (item.disabled) return -1;
    if (item.audioOnly) return preference === "Audio" ? 1e8 : 0;
    const height = parseInt(item.quality || item.qualityHint || "", 10) || 0;
    if (!height) return 1;
    return height <= cap ? 1e6 + height : 1e5 - height;
  }
  function matchingType(item) {
    const type = item.container || item.type || panelType(item);
    return Number(format === "Webm" ? type === "webm" : format === "Mp4" && ["mp4", "m4v", "m4a"].includes(type));
  }
  return [...items].sort((a, b) => score(b) - score(a) || matchingType(b) - matchingType(a));
}

function visibleItems(tabId) {
  // The newest video first; the qualities of one video best first.
  const preset = sitePreset(tabId);
  let first = [];
  // klippo:youtube-start
  first = preferredFirst(youtubeItems(tabId), preset?.quality, preset?.format); // YouTube qualities come before the other videos
  // klippo:youtube-end
  const groups = new Map();
  // Files that are parts of an HLS stream are offered through the stream.
  const parts = segmentFiles.get(tabId);
  for (const m of media.get(tabId) || []) {
    if (m.hidden || m.unverified || (m.preview && !m.element) || (m.kind === "file" && parts?.has(withoutQuery(m.url)))) continue;
    // Keep a Reel's picture ahead of its separate sound even if audio arrived last.
    const group = m.parent || (m.instagram && pairedAudio(tabId, m)?.key) || m.key;
    if (!groups.has(group)) groups.set(group, []);
    groups.get(group).push(m.instagram && isAudioFile(m) ? { ...m, audioOnly: true } : m);
  }
  const found = [...groups.values()]
    .reverse()
    .flatMap((g) => {
      const audio = g.filter((m) => m.audioOnly).sort((a, b) => (b.audioRank || 0) - (a.audioRank || 0));
      const videos = g.filter((m) => !m.audioOnly).sort((a, b) => (b.bandwidth || 0) - (a.bandwidth || 0));
      // Prefer the selected language for audio-only downloads as well.
      if (videos.length && audio.length > 1) {
        const { audioUrl } = mediaSize(videos[0], tabId);
        const selected = audio.findIndex(a => a.url === audioUrl);
        if (selected > 0) audio.unshift(...audio.splice(selected, 1));
      }
      return preferredFirst(videos.concat(videos.length ? audio.slice(0, 1) : audio), preset?.quality, preset?.format);
    })
    .map((m) => describe(m, tabId));
  return first.concat(found);
}

// The list goes to the page at once, then at most once in NOTIFY_MS. (A timer
// that restarts at each change held the list back while a player loaded parts.)
const NOTIFY_MS = 200;
const notifyTimers = new Map();
const lastNotify = new Map();
function changed(tabId) {
  persist();
  if (notifyTimers.has(tabId)) return; // the notice on its way carries this change too
  const wait = Math.max(0, NOTIFY_MS - (Date.now() - (lastNotify.get(tabId) || 0)));
  notifyTimers.set(
    tabId,
    setTimeout(() => {
      notifyTimers.delete(tabId);
      lastNotify.set(tabId, Date.now());
      refreshBadge(tabId);
      const items = visibleItems(tabId);
      Promise.resolve(api.tabs.sendMessage(tabId, { type: "klippo-media", items })).catch(() => {});
      Promise.resolve(api.runtime.sendMessage({ type: "klippo-popup-media", tabId, items })).catch(() => {});
    }, wait)
  );
}

function clearTab(tabId) {
  forgetPlaylists(tabId);
  inspected.delete(tabId); // a new page reads its playlists again
  let hadVideo = false;
  // klippo:youtube-start
  const yt = youtube.get(tabId);
  if (yt) {
    hadVideo = true;
    // content.js sends the new video's stream list after the page changes.
    yt.info = null;
    yt.templates = yt.templates.filter((t) => Date.now() - t.time < KEEP_ON_NAVIGATION_MS);
  }
  // klippo:youtube-end
  const list = media.get(tabId);
  if (list) {
    const page = tabUrls.get(tabId);
    const checked = new Set(list.filter(m => m.checkedPage).map(m => m.key));
    const keep = list.filter(m => !checked.has(m.key) && !checked.has(m.parent) &&
      !(m.frames?.length === 1 && m.frames[0] === 0 && m.referer && page && m.referer !== page) &&
      Date.now() - m.time < KEEP_ON_NAVIGATION_MS);
    if (keep.length) media.set(tabId, keep);
    else media.delete(tabId);
  }
  if (!media.has(tabId)) {
    segmentFiles.delete(tabId);
    audioPlaylists.delete(tabId);
    audioDetails.delete(tabId);
  }
  if (hadVideo || list) changed(tabId);
}

// A file that a page fetches itself (fetch / XMLHttpRequest) and then saves
// without a normal browser download never reaches downloads.onDeterminingFilename,
// so Klippo would miss it; file hosts such as gofile deliver files this way.
// When such a response says it is an attachment, hand its address to Klippo,
// which gets its own copy. This watches headers only; it cannot stop the page.
const attachmentOffered = new Set(); // request ids already sent to Klippo

/** The file name in a Content-Disposition header (RFC 5987 `filename*` first). */
function dispositionName(value) {
  const star = /filename\*\s*=\s*[^']*''([^;]+)/i.exec(value);
  if (star) {
    try {
      return decodeURIComponent(star[1].trim().replace(/^"|"$/g, ""));
    } catch (e) {}
  }
  const plain = /filename\s*=\s*"([^"]*)"/i.exec(value) || /filename\s*=\s*([^;]+)/i.exec(value);
  return plain ? plain[1].trim() : "";
}

async function isIncognitoTab(tabId) {
  if (tabId < 0) return false;
  try {
    return !!(await api.tabs.get(tabId)).incognito;
  } catch (e) {
    return false;
  }
}

async function maybeCaptureAttachment(details) {
  if (details.type !== "xmlhttprequest" || details.method !== "GET" || details.tabId < 0) return;
  if (details.statusCode !== 200 && details.statusCode !== 206) return;
  if (!/^https?:/i.test(details.url) || attachmentOffered.has(details.requestId)) return;
  const headers = details.responseHeaders || [];
  const header = (name) => headers.find((h) => h.name.toLowerCase() === name);
  const cd = header("content-disposition");
  if (!attachmentDisposition(cd?.value)) return;
  const generation = captureGeneration;
  await sitesReady;
  if (attachmentMode(details) || attachmentOffered.has(details.requestId)) return;
  const ct = header("content-type");
  const mime = ct ? (ct.value || "").split(";")[0].trim().toLowerCase() : "";
  // Web apps (Google's search suggestions, many JSON APIs) answer an XHR with
  // data and an "attachment" disposition for security. That is page data, not a
  // file the user wants, so take only real downloadable types.
  if (!mime || /json|javascript|ecmascript|^text\/(html|css|xml)$|^application\/(xml|x-www-form-urlencoded)$/.test(mime)) return;
  attachmentOffered.add(details.requestId);
  if (attachmentOffered.size > 300) attachmentOffered.delete(attachmentOffered.values().next().value);
  if (!(await isEnabled())) return;
  // Off by default: a web app such as webmail fetches files it does not mean to
  // save, so take page-fetched files only when the user turned this option on.
  await loadConfig(false);
  if (!hostConfig.captureFetched || generation !== captureGeneration) return;
  const size = responseSize(details.statusCode, header("content-range")?.value, header("content-length")?.value,
    header("content-encoding")?.value, false);
  let name = dispositionName(cd.value || "");
  if (!name) {
    try {
      name = baseName(new URL(details.url).pathname);
    } catch (e) {}
  }
  try {
    const privateTab = !!details.incognito || await isIncognitoTab(details.tabId);
    const proxy = await browserProxy();
    const cookies = await cookieHeader(details.url, privateTab);
    if (generation !== captureGeneration) return;
    await sendToHost({
      action: "download",
      force: false,
      browser_proxy: proxy || null,
      url: details.url,
      referer: details.documentUrl || details.originUrl || details.initiator || "",
      private: privateTab,
      cookies,
      user_agent: navigator.userAgent,
      filename: baseName(name) || "download",
      file_size: size,
      mime,
      post_data: null,
      post_type: null,
    });
  } catch (e) {
    // The native host is not running; the page keeps its own copy.
  }
}

// A response can arrive after the player has switched lessons. Keep
// only in-flight request IDs, never the body, headers or requested URL.
const tabUrls = new Map();
const mediaRequests = new Map();
const playerFilter = { urls: ["http://*/*", "https://*/*"], types: ["xmlhttprequest", "media"] };
api.webRequest.onBeforeRequest.addListener(details => {
  if (details.tabId < 0 || !details.requestId || !tabUrls.has(details.tabId) || mediaRequests.has(details.requestId)) return;
  mediaRequests.set(details.requestId, { tab: details.tabId, stale: false });
  if (mediaRequests.size > 1024) mediaRequests.delete(mediaRequests.keys().next().value);
}, playerFilter);

api.webRequest.onHeadersReceived.addListener(
  function received(details) {
    if ((details.statusCode === 200 || details.statusCode === 206) &&
        details.responseHeaders?.some(h => /^content-disposition$/i.test(h.name) && attachmentDisposition(h.value))) {
      if (!resolveRouteContext(details, received)) return;
      const mode = attachmentMode(details);
      if (mode) {
        rememberRoute(details.url, details.incognito, mode);
        return;
      }
    }
    const started = mediaRequests.get(details.requestId);
    if (started?.stale && started.tab === details.tabId &&
        !(details.frameId === 0 && details.documentUrl && mediaAddress(details.documentUrl) === tabUrls.get(details.tabId))) {
      maybeCaptureAttachment(details);
      return;
    }
    const item = classify(details);
    if (!item) noteBinaryResponse(details);
    if (item) {
      if (staleLink(details.tabId, item.key, details.frameId)) return;
      awaitPlayerPlaylist(details, item);
      addMedia(details.tabId, item);
    }
    maybeCaptureAttachment(details);
  },
  { urls: ["http://*/*", "https://*/*"] },
  ["responseHeaders"]
);

function mediaRequestFinished(details) {
  const started = mediaRequests.get(details.requestId);
  mediaRequests.delete(details.requestId);
  if (!started?.stale && details.type !== "media") playerRequestFinished(details);
}
api.webRequest.onCompleted.addListener(mediaRequestFinished, playerFilter);
api.webRequest.onErrorOccurred.addListener(mediaRequestFinished, playerFilter);

api.tabs.onUpdated.addListener((tabId, info) => {
  if (!info.url) return;
  const page = info.url.split("#")[0];
  const before = tabUrls.get(tabId);
  tabUrls.set(tabId, page);
  if (before !== page) { // Preserve ordinary #anchor changes.
    if (before) for (const request of mediaRequests.values()) if (request.tab === tabId) request.stale = true;
    restored.then(() => clearTab(tabId));
  }
});

api.tabs.onRemoved.addListener((tabId) => {
  forgetPlaylists(tabId);
  tabUrls.delete(tabId);
  for (const [id, request] of mediaRequests) if (request.tab === tabId) mediaRequests.delete(id);
  clearTimeout(notifyTimers.get(tabId));
  notifyTimers.delete(tabId);
  lastNotify.delete(tabId);
  inspected.delete(tabId);
  segmentFiles.delete(tabId);
  audioPlaylists.delete(tabId);
  audioDetails.delete(tabId);
  restored.then(() => {
    for (const list of Object.values(savedLists)) list.delete(tabId);
    persist();
  });
});

/** Base64 of an ArrayBuffer or a byte array (stream request bodies). */
function toBase64(buffer) {
  const bytes = new Uint8Array(buffer);
  let text = "";
  for (let i = 0; i < bytes.length; i += 0x8000) text += String.fromCharCode.apply(null, bytes.subarray(i, i + 0x8000));
  return btoa(text);
}

// klippo:youtube-start
// extension/package.ps1 leaves the YouTube parts (between the marker lines)
// out of the Chrome Web Store package: the store does not allow YouTube
// downloads. The Edge and Firefox packages and the folders keep them.
// ---------------------------------------------------------------------------
// YouTube
//
// YouTube's web player streams through SABR: it POSTs a protobuf request to a
// googlevideo.com "videoplayback?sabr=1" address. The address already has the
// player's "n" value and the body has the stream configuration and the
// proof-of-origin token, so Klippo can send the same request again and fetch
// every segment. content.js (through youtube_main.js) sends the stream list.
// ---------------------------------------------------------------------------

const MAX_TEMPLATES = 4;
// Multichannel and Dolby audio formats: not every player can play them.
const SURROUND_AUDIO = new Set([256, 258, 327, 328, 380]);

function ytState(tabId) {
  let yt = youtube.get(tabId);
  if (!yt) {
    yt = { info: null, templates: [], ad: false };
    youtube.set(tabId, yt);
  }
  return yt;
}

api.webRequest.onBeforeRequest.addListener(
  (details) => {
    if (details.tabId < 0 || details.method !== "POST" || !/[?&]sabr=1(&|$)/.test(details.url)) return;
    const raw = details.requestBody && details.requestBody.raw;
    if (!raw || !raw.length || !raw[0].bytes) return;
    const body = toBase64(raw[0].bytes);
    restored.then(() => {
      const yt = ytState(details.tabId);
      const first = !yt.templates.length;
      yt.templates.push({ url: details.url, body, time: Date.now(), ad: yt.ad });
      while (yt.templates.length > MAX_TEMPLATES) yt.templates.shift();
      persist();
      if (first) changed(details.tabId); // the qualities become available
    });
  },
  { urls: ["*://*.googlevideo.com/videoplayback*"] },
  ["requestBody"]
);

// Subtitles: YouTube can ask for a token (pot) that only the player makes. When
// subtitles are on in the player, its own request shows the token. The token
// is bound to the video, so Klippo can use it for every language of the video.
api.webRequest.onBeforeRequest.addListener(
  (details) => {
    if (details.tabId < 0) return;
    let p;
    try {
      p = new URL(details.url).searchParams;
    } catch (e) {
      return;
    }
    const videoId = p.get("v");
    if (!p.get("pot") || !/^[\w-]{11}$/.test(videoId || "")) return;
    restored.then(() => {
      ytState(details.tabId).captionToken = { videoId, pot: p.get("pot"), potc: p.get("potc") || "1", c: p.get("c") || "WEB", cver: p.get("cver") || "" };
      persist();
    });
  },
  { urls: ["*://*.youtube.com/api/timedtext*"] }
);

/** The video's subtitles for Klippo: WebVTT addresses with the player's token. */
function youtubeCaptions(yt, videoId) {
  const list = (yt.info && Array.isArray(yt.info.captions)) ? yt.info.captions : [];
  const token = yt.captionToken && yt.captionToken.videoId === videoId ? yt.captionToken : null;
  const captions = [];
  let needPlayer = false;
  for (const c of list) {
    let url;
    try {
      url = new URL(c.url);
    } catch (e) {
      continue;
    }
    if (url.protocol !== "https:") continue;
    // yt-dlp's test: the "exp" value names the experiment that needs the token.
    const needsToken = url.searchParams.getAll("exp").some((e) => /xpe|xpv/.test(e));
    if (needsToken && !token) {
      needPlayer = true;
      continue;
    }
    url.searchParams.set("fmt", "vtt");
    url.searchParams.delete("xosf");
    if (token) {
      url.searchParams.set("pot", token.pot);
      url.searchParams.set("potc", token.potc);
      url.searchParams.set("c", token.c);
      if (token.cver) url.searchParams.set("cver", token.cver);
    }
    captions.push({ name: String(c.name || c.lang || ""), lang: String(c.lang || ""), url: url.href, auto: !!c.auto });
  }
  return { captions, needPlayer: needPlayer && !captions.length };
}

/** The newest stream session that was not recorded during an ad. */
function latestTemplate(yt) {
  const real = yt.templates.filter((t) => !t.ad);
  return real[real.length - 1] || null;
}

function codecOf(mime) {
  const m = /codecs="([^".]+)/.exec(mime || "");
  return m ? m[1] : "";
}

function youtubeLanguage(formats, anyTrack, languages = hostConfig.audioLanguages) {
  if (anyTrack) return formats;
  if (languages?.length) {
    const tracks = new Map();
    for (const f of formats) {
      const id = f.audioTrackId;
      if (id && !tracks.has(id)) tracks.set(id, { id, lang: id.split(".")[0], name: f.audioTrackName, isDefault: f.audioDefault });
    }
    const chosen = preferredAudio([...tracks.values()], languages, false);
    if (chosen) return formats.filter(f => f.audioTrackId === chosen.id);
  }
  return formats.filter(f => f.audioDefault);
}

/** AAC audio (itag 140 when YouTube has it); `anyTrack` also takes dubbed audio. */
function pickAudio(formats, anyTrack = false, languages) {
  const m4a = youtubeLanguage(formats.filter((f) => f.mime.startsWith("audio/mp4") && codecOf(f.mime) === "mp4a" && !SURROUND_AUDIO.has(f.itag)), anyTrack, languages);
  return (
    m4a.find((f) => f.itag === 140 && !f.xtags) ||
    m4a.find((f) => f.itag === 140) ||
    m4a.sort((a, b) => b.bitrate - a.bitrate)[0] ||
    null
  );
}

/** Opus audio for WebM video (itag 251 when YouTube has it). */
function pickOpus(formats, anyTrack = false, languages) {
  const opus = youtubeLanguage(formats.filter((f) => f.mime.startsWith("audio/webm") && codecOf(f.mime) === "opus" && !SURROUND_AUDIO.has(f.itag)), anyTrack, languages);
  return opus.find((f) => f.itag === 251 && !f.xtags) || opus.find((f) => f.itag === 251) || opus.sort((a, b) => b.bitrate - a.bitrate)[0] || null;
}

const isWebm = (f) => !!f && f.mime.startsWith("video/webm");

/** The audio that joins `video`: AAC in MP4, Opus with WebM video. */
function audioFor(formats, video, languages) {
  return isWebm(video) ? pickOpus(formats, false, languages) : pickAudio(formats, false, languages);
}

/** Prefer compatible WebM on request. Otherwise try H.264, AV1, then VP9. */
function pickVideos(formats, opus = pickOpus(formats), format = "Any") {
  const rank = (f) => {
    const codec = codecOf(f.mime);
    if (f.mime.startsWith("video/mp4")) return { avc1: 3, av01: 2 }[codec] || 0;
    return isWebm(f) && (codec === "vp09" || codec === "vp9") && opus ? (format === "Webm" ? 4 : 1) : 0;
  };
  const byQuality = new Map();
  for (const f of formats) {
    if (!rank(f)) continue;
    const label = f.quality || `${f.height}p`;
    const have = byQuality.get(label);
    if (!have || rank(have) < rank(f)) byQuality.set(label, f);
  }
  return [...byQuality.values()].sort((a, b) => b.height - a.height || b.fps - a.fps);
}

function videoCodecLabel(f) {
  return { avc1: "H.264", av01: "AV1", vp09: "VP9", vp9: "VP9" }[codecOf(f.mime)] || "";
}

function youtubeSize(info, video, audio) {
  if (!audio) return null;
  const size = f => validBytes(f.size) || bitrateSize(f.averageBitrate || f.bitrate, f.durationMs / 1000 || info.lengthSeconds);
  return video ? combinedSize(size(video), size(audio)) : size(audio);
}

function youtubeItems(tabId) {
  const yt = youtube.get(tabId);
  if (!yt || !yt.info) return [];
  const info = yt.info;
  if (info.drm) {
    // Paid or rented films: the streams are DRM-encrypted. Show one disabled
    // entry so the panel says why, like an encrypted HLS or DASH stream.
    return [{
      key: `yt:${info.videoId}:drm`,
      kind: "youtube",
      url: `https://www.youtube.com/watch?v=${info.videoId}`,
      text: ["Video", "MP4", "DRM-protected"].join(" · "),
      type: "mp4",
      size: null,
      disabled: true, encrypted: true,
      note: "DRM-protected video, Klippo cannot download it",
    }];
  }
  if (info.isLive) {
    if ((media.get(tabId) || []).some(m => m.kind === "hls" && m.live)) return [];
    return [{
      key: "yt:" + info.videoId + ":live", kind: "youtube", type: "mp4", size: null, disabled: true,
      url: "https://www.youtube.com/watch?v=" + info.videoId,
      text: "Live · HLS unavailable", note: "This broadcast has no supported HLS recording playlist.",
    }];
  }
  const languages = audioLanguages(tabId);
  const audio = pickAudio(info.formats, false, languages);
  if (!audio) return [];
  const chapterLabel = info.chapters?.length ? " · " + info.chapters.length + " chapters" : "";
  const note = latestTemplate(yt) ? "" : "Play the video for a moment, then choose again";
  const url = `https://www.youtube.com/watch?v=${info.videoId}`;
  const opus = pickOpus(info.formats, false, languages);
  const items = pickVideos(info.formats, opus, sitePreset(tabId)?.format).map((v) => {
    const size = youtubeSize(info, v, isWebm(v) ? opus : audio);
    return {
      key: `yt:${info.videoId}:${v.itag}`,
      quality: v.height,
      kind: "youtube",
      url,
      text: [v.quality || `${v.height}p`, isWebm(v) ? "WebM" : "MP4", videoCodecLabel(v), estimatedSizeText(size)].filter(Boolean).join(" · ") + chapterLabel,
      type: isWebm(v) ? "webm" : "mp4",
      size,
      disabled: !!note,
      note,
    };
  });
  const size = youtubeSize(info, null, audio);
  items.push({
    key: `yt:${info.videoId}:audio`,
    audioOnly: true,
    kind: "youtube",
    url,
    text: ["Audio only", "M4A", estimatedSizeText(size)].join(" · ") + chapterLabel,
    type: "m4a",
    size,
    disabled: !!note,
    note,
  });
  return items;
}

function ytFormat(f) {
  return { itag: f.itag, lmt: f.lmt, xtags: f.xtags || "", size: f.size || null, mime: f.mime.split(";")[0] };
}

/** The audio languages of a dubbed video: the AAC and Opus stream of each (none for one language). */
function youtubeAudioTracks(info, video) {
  const byId = new Map();
  for (const f of info.formats) {
    if (!f.audioTrackId || !f.mime.startsWith("audio/")) continue;
    if (!byId.has(f.audioTrackId)) byId.set(f.audioTrackId, []);
    byId.get(f.audioTrackId).push(f);
  }
  if (byId.size < 2) return [];
  const tracks = [];
  for (const [id, list] of byId) {
    const m4a = pickAudio(list, true);
    const opus = pickOpus(list, true);
    if (!m4a && !opus) continue;
    tracks.push({
      name: list[0].audioTrackName || id,
      lang: id.split(".")[0],
      default: list.some((f) => f.audioDefault),
      m4a: m4a ? ytFormat(m4a) : null,
      opus: opus ? ytFormat(opus) : null,
      download_estimate: youtubeSize(info, video, isWebm(video) ? opus : m4a),
    });
  }
  return tracks.length > 1 ? tracks : [];
}

async function downloadYoutube(tabId, key) {
  await restored;
  if (configLoading) await configLoading;
  const [, videoId, which] = key.split(":");
  const yt = youtube.get(tabId);
  if (!yt || !yt.info || yt.info.videoId !== videoId) return { ok: false, error: "This video is no longer open in the tab." };
  if (yt.info.isLive) return { ok: false, error: "Choose a live HLS quality to record this broadcast." };
  if (yt.info.drm) return { ok: false, error: "This video is DRM-protected. Klippo cannot download it." };
  const tpl = latestTemplate(yt);
  if (!tpl) return { ok: false, error: "Play the video for a moment, then choose again." };
  const languages = audioLanguages(tabId);
  const video = which === "audio" ? null : pickVideos(yt.info.formats, pickOpus(yt.info.formats, false, languages), sitePreset(tabId)?.format).find((v) => String(v.itag) === which);
  const audio = audioFor(yt.info.formats, video, languages);
  if (!audio || (which !== "audio" && !video)) return { ok: false, error: "YouTube no longer lists this quality." };

  const url = `https://www.youtube.com/watch?v=${videoId}`;
  const spec = {
    video_id: videoId,
    sabr_url: tpl.url,
    template: tpl.body,
    video: video ? ytFormat(video) : null,
    audio: ytFormat(audio),
    duration_ms: yt.info.lengthSeconds * 1000,
  };
  // Dubbed audio and subtitles: Klippo shows them in "Download File Info".
  const tracks = youtubeAudioTracks(yt.info, video);
  if (tracks.length) spec.audio_tracks = tracks;
  const subs = youtubeCaptions(yt, videoId);
  if (subs.captions.length) spec.captions = subs.captions;
  if (subs.needPlayer) spec.captions_need_player = true;
  const name = cleanName(yt.info.title) || videoId;
  let resp;
  try {
    resp = await sendToHost({
      action: "download",
      force: true,
      url,
      referer: url,
      private: await isIncognitoTab(tabId),
      user_agent: navigator.userAgent,
      filename: `${name}.${!video ? "m4a" : isWebm(video) ? "webm" : "mp4"}`,
      media_type: "youtube",
      media: {
        page: url, title: name, channel: yt.info.channel || "", poster: yt.info.poster || "",
        playlist: yt.info.playlist || "",
        height: video?.height || 0, audio_only: !video, estimate: youtubeSize(yt.info, video, audio),
        duration: Math.round(yt.info.lengthSeconds || 0),
        chapters: yt.info.chapters || [],
      },
      youtube: spec,
    });
  } catch (e) {
    return { ok: false, error: "Klippo is not reachable. Run \"klippo.exe install-host\" and reload the extension." };
  }
  if (resp && resp.status === "ok") return { ok: true };
  return { ok: false, error: (resp && resp.message) || "Klippo did not take the download." };
}

// klippo:youtube-end

// An element can be the only source on a restored page or when a service
// worker owns the request. Never let a fallback turn a manifest into an MP4.
async function addElementMedia(tabId, msg, frameId) {
  await restored;
  const address = playerAddress(msg.url);
  if (!address || flaticonRequest(address)) return "";
  const url = mediaKey(address);
  const ext = extOf(url);
  const declared = mediaMime(msg.mime);
  if (notMedia(declared) || mediaPart(url, declared)) return "";
  const stream = manifestKind(url, declared);
  const list = media.get(tabId);
  const known = list?.find(m => m.key === url);
  if (staleLink(tabId, url, frameId)) return "";
  const short = msg.width && msg.height ? Math.min(msg.width, msg.height) : msg.height || 0;
  const quality = short ? short + "p" : "";
  if (known && (!stream || known.kind !== "file")) {
    const update = { key: url, ...mediaFrames(frameId) };
    if (known.kind === "file") {
      update.element = true;
      if (quality && !known.quality) update.quality = quality;
    }
    await addMedia(tabId, update);
    return url;
  }
  // New evidence (a response type or selected <source>) can correct an
  // earlier file guess. Drop file-specific metadata and pending range reads.
  if (known) list.splice(list.indexOf(known), 1);
  const mime = stream ? manifestMime(stream) : MEDIA_EXTS[ext] ||
    (MIME_EXTS[declared] ? declared : msg.audio ? "audio/mpeg" : "video/mp4");
  const parsed = webAddress(url);
  await addMedia(tabId, {
    ...(!stream && instagramTrack(parsed, encodingInfo(parsed), msg.pageUrl, mime)),
    ...mediaFrames(frameId),
    element: true,
    key: url, url,
    kind: stream || "file",
    ...(stream === "hls" && needsHlsCheck(url, "") && { unverified: true }),
    mime,
    size: null,
    quality: stream ? "" : quality,
    referer: mediaAddress(msg.pageUrl),
    name: "",
    time: Date.now(),
  });
  return url;
}

function cleanName(name) {
  return (name || "")
    .replace(/[<>:"/\\|?*\x00-\x1f]+/g, " ")
    .replace(/\s+/g, " ")
    .trim()
    .replace(/[. ]+$/, "")
    .slice(0, 150);
}

function mediaFileName(item, title) {
  if (item.name) return cleanName(item.name);
  let base = cleanName(title);
  if (!base) {
    try {
      base = cleanName(decodeURIComponent(baseName(new URL(item.url).pathname)).replace(/\.[^.]*$/, ""));
    } catch (e) {}
  }
  base = base || "video";
  const siblings = (media.get(item.tabId) || []).filter((m) => m.parent && m.parent === item.parent);
  if (item.angle && item.kind === "dash") base += " (" + cleanName(item.angle) + ")";
  if (item.quality && siblings.length > 1) base += ` (${item.quality})`;
  if (item.kind === "hls" && item.audioOnly) return base + ".m4a";
  if (item.kind === "hls") return item.fmp4 ? `${base}.mp4` : base; // Klippo picks .mp4 or .ts by content
  if (item.kind === "dash") return base + (item.mixed ? ".mkv" : item.container === "webm" ? ".webm" : ".mp4");
  const ext = MEDIA_EXTS[extOf(item.url)] ? extOf(item.url) : MIME_EXTS[item.mime] || "mp4";
  return `${base}.${ext}`;
}

// A double click (or two frames answering one click) must not add the file twice.
const recentSends = new Map();
const REPEAT_MS = 4000;

async function downloadMedia(tabId, key, frameUrl, poster, allowVideoOnly = false, audioId) {
  if (audioId != null && (typeof audioId !== "string" || !audioId || audioId.length > 64)) return { ok: false, error: "Invalid audio selection." };
  const checked = media.get(tabId)?.find(m => m.key === key && m.checkedChoice);
  const id = JSON.stringify([tabId, key, audioId, checked?.audioUrl]);
  const now = Date.now();
  for (const [name, sent] of recentSends) {
    if (sent.until <= now) recentSends.delete(name);
  }
  if (recentSends.has(id)) return recentSends.get(id).job;
  const job = sendMedia(tabId, key, frameUrl, poster, allowVideoOnly, audioId);
  const pending = { job, until: Infinity };
  recentSends.set(id, pending);
  try {
    const result = await job;
    if (result?.ok) pending.until = Date.now() + REPEAT_MS;
    return result;
  } finally {
    if (pending.until === Infinity) recentSends.delete(id); // Retry a failed send immediately.
  }
}

async function sendMedia(tabId, key, frameUrl, poster, allowVideoOnly, audioId) {
  // klippo:youtube-start
  if (typeof key === "string" && key.startsWith("yt:")) return downloadYoutube(tabId, key);
  // klippo:youtube-end
  await restored;
  const item = (media.get(tabId) || []).find((m) => m.key === key);
  if (!item || item.unverified || item.hidden) return { ok: false, error: "This video is no longer in the list. Play it again." };
  let tab = null;
  try {
    tab = await api.tabs.get(tabId);
  } catch (e) {}
  if ((item.kind === "dash" || item.kind === "hls" && !item.live) && !item.parent && (runningReads.has(item) || pendingPlaylists.get(tabId)?.has(key))) {
    return { ok: false, error: "Still checking the stream. Choose a quality in a moment." };
  }
  if (item.kind === "file" && item.hasAudio !== true && !isAudioFile(item)) {
    if (!(await tracksReady(tabId, item))) return { ok: false, error: "Still checking the audio. Try again in a moment." };
    if (!media.get(tabId)?.includes(item) || item.hidden) return { ok: false, error: "This video is no longer in the list. Play it again." };
  }
  if (item.encrypted && !hostConfig.drm) await loadConfig(false);
  if (item.encrypted && !drmDownloadable(item)) return { ok: false, error: "This stream is DRM-protected. Klippo cannot download it." };
  if (item.unsupported) return { ok: false, error: item.unsupported };
  if (item.requiresDash) {
    await loadConfig(false);
    if (hostConfig.build < (item.multiLive ? ADVANCED_LIVE_BUILD : DASH_CAPTURE_BUILD)) {
      return { ok: false, error: "Update Klippo to save this DASH stream." };
    }
  }
  const filename = mediaFileName({ ...item, tabId }, tab && tab.title);
  const override = audioId && selectedTrack(item, tabId, audioId);
  const staleAudio = { ok: false, error: "The audio tracks changed. Choose the soundtrack again." };
  if (audioId && !override) return staleAudio;
  const { bytes, estimated, audioUrl } = mediaSize(item, tabId, override);
  const update = streamUpdateReason(item, tabId, audioUrl);
  if (update) return { ok: false, error: update };
  // A stream shown with sound may have lost its companion since the last repaint.
  if (!allowVideoOnly && instagramVideoOnly(item, audioUrl)) {
    return { ok: false, error: "Play the Reel with sound, or choose the video-only option." };
  }
  const privateTab = tab ? !!tab.incognito : await isIncognitoTab(tabId);
  let resp;
  try {
    const cookies = await cookieHeader(item.url, privateTab);
    // The tab or media list may have changed while looking up the frame,
    // language, matched audio and cookies. Never hand off a stale selection.
    if (!media.get(tabId)?.includes(item) || item.hidden || playlistBusy(tabId, item) ||
        (item.kind === "file" && segmentFiles.get(tabId)?.has(withoutQuery(item.url)))) {
      return { ok: false, error: "The available streams changed. Choose the current video again." };
    }
    if (item.encrypted && !drmDownloadable(item)) return { ok: false, error: "This stream is DRM-protected. Klippo cannot download it." };
    if (item.unsupported) return { ok: false, error: item.unsupported };
    const changedRequirement = streamUpdateReason(item, tabId, audioUrl);
    if (changedRequirement) return { ok: false, error: changedRequirement };
    if (audioId && selectedTrack(item, tabId, audioId) !== override || audioUrl !== mediaSize(item, tabId, override).audioUrl) return staleAudio;
    const group = item.kind === "hls" && item.parent && media.get(tabId)?.find(m => m.key === item.parent)?.audioGroups?.[item.audioGroup];
    const oldMix = hostConfig.build < AUDIO_PICKER_BUILD && Array.isArray(group) && group.some(t => t.role) && audioLanguages(tabId).length;
    const manual = item.kind === "hls" && !!(override || oldMix);
    // Old builds reapply saved languages when given a master. Send those
    // builds the chosen pair directly. New builds retain subtitle discovery.
    const keepMaster = !manual || hostConfig.build >= AUDIO_PICKER_BUILD;
    const pin = manual && keepMaster ? "#klippo-audio=" + (audioUrl ? "selected" : "embedded") : "";
    const drm = item.encrypted ? drmForItem(item, tabId) : null;
    resp = await sendToHost({
      action: "download",
      force: true,
      ...(drm && { drm }),
      url: dashDownloadUrl(item, tabId, override) + pin,
      referer: mediaAddress(item.referer) || mediaAddress(frameUrl) || mediaAddress(tab?.url),
      private: privateTab,
      cookies,
      user_agent: navigator.userAgent,
      filename,
      media: {
        page: mediaAddress(tab?.url) || mediaAddress(frameUrl) || mediaAddress(item.referer),
        title: tab?.title || filename,
        poster: /^https?:/i.test(poster || "") ? poster : "",
        height: parseInt(item.quality || item.qualityHint || "", 10) || 0,
        live: (item.kind === "hls" || item.kind === "dash") && !!item.live,
        duration: item.live ? 0 : Math.max(0, Math.round(item.duration || 0)),
        estimate: bytes,
        audio_only: !!item.audioOnly || isAudioFile(item),
        expects_audio: audioUrl || item.withAudio || item.hasAudio ? true : item.noAudio || item.hasAudio === false ? false : null,
      },
      file_size: estimated ? null : bytes,
      mime: item.mime || "",
      media_type: item.kind === "hls" || item.kind === "dash" ? "hls" : "",
      audio_url: audioUrl,
      // The master playlist of an HLS quality: Klippo reads its audio languages and subtitles.
      master_url: keepMaster && item.kind === "hls" && /^https?:/i.test(item.parent || "") ? item.parent : "",
    });
  } catch (e) {
    return { ok: false, error: "Klippo is not reachable. Run \"klippo.exe install-host\" and reload the extension." };
  }
  if (resp && resp.status === "ok") return { ok: true };
  return { ok: false, error: (resp && resp.message) || "Klippo did not take the download." };
}

// ---------------------------------------------------------------------------
// Messages from content.js and popup.js
// ---------------------------------------------------------------------------

async function handleMessage(msg, sender) {
  const tabId = msg.tabId ?? (sender.tab && sender.tab.id);
  switch (msg.type) {
    case "get-media": {
      await restored;
      await loadConfig(!sender.tab);
      const site = await tabPreferences(tabId, sender);
      return { items: visibleItems(tabId), frameId: sender.frameId, ...(site ? { site } : {}) };
    }
    case "save-preset":
      return savePreset(msg, sender);
    case "get-panel-config":
      await loadConfig(false);
      return { panel: hostConfig.panel, magnet: hostConfig.magnet };
    case "magnet": {
      // A clicked magnet link: Klippo downloads the torrent.
      if (!/^magnet:\?/i.test(msg.url || "")) return { ok: false };
      try {
        const r = await sendToHost({ action: "download", private: !!sender.tab?.incognito, url: msg.url, referer: (sender.tab && sender.tab.url) || "" });
        return { ok: !!r && r.status === "ok" };
      } catch (e) {
        return { ok: false };
      }
    }
    case "download-links": {
      // The panel for selected links: the links go to Klippo's batch download list.
      const urls = (Array.isArray(msg.urls) ? msg.urls : []).filter((u) => /^(https?|ftp):/i.test(u));
      if (!urls.length) return { ok: false, error: "No links" };
      try {
        const r = await sendToHost({ action: "batch", urls, private: !!sender.tab?.incognito });
        return r && r.status === "ok" ? { ok: true } : { ok: false, error: (r && r.message) || "Klippo did not take the links" };
      } catch (e) {
        return { ok: false, error: "Klippo is not reachable" };
      }
    }
    case "frame-video-hints":
      collectFrameHints(msg, sender);
      return { ok: true };
    case "page-suggestions": {
      if (sender.tab) return { items: [] };
      await restored;
      const diagnostics = {};
      const items = await pageSuggestions(tabId, diagnostics);
      const entries = media.get(tabId) || [];
      diagnostics.segments = segmentFiles.get(tabId)?.size || 0;
      diagnostics.pending = entries.filter(m => m.unverified || playlistBusy(tabId, m)).length;
      diagnostics.previews = entries.filter(m => m.previewPlaylist || m.preview && !m.element).length;
      return { items, diagnostics };
    }
    case "check-page-video":
      return checkPageVideo(msg, sender);
    case "video-signature":
      return acceptVideoSignature(msg, sender);
    case "player-playlist":
      return playerPlaylist(msg, sender);
    case "element-media":
      if (sender.tab && /^https?:/i.test(msg.url || "")) await addElementMedia(sender.tab.id, msg, sender.frameId);
      return { ok: true };
    // klippo:youtube-start
    case "youtube-info": {
      const info = msg.info;
      if (!sender.tab || !info || typeof info.videoId !== "string" || !Array.isArray(info.formats)) return { ok: false };
      await restored;
      if (sender.tab.url) tabUrls.set(tabId, sender.tab.url.split("#")[0]);
      if (info.formats.some(f => f.audioTrackId)) await loadConfig(false);
      const yt = ytState(sender.tab.id);
      const changedVideo = !yt.info || yt.info.videoId !== info.videoId;
      // Player messages originate in the page. Forward only bounded metadata
      // and allow a live manifest only on the YouTube media host.
      const chapters = !info.isLive && !info.drm && Array.isArray(info.chapters) ? info.chapters.slice(0, 500)
        .filter(c => typeof c?.title === "string" && Number.isSafeInteger(c.start_ms) && c.start_ms >= 0 &&
          Number.isSafeInteger(c.end_ms) && c.end_ms > c.start_ms && c.end_ms <= info.lengthSeconds * 1000)
        .map(c => ({ title: c.title.slice(0, 160), start_ms: c.start_ms, end_ms: c.end_ms })) : [];
      const playlist = typeof info.playlist === "string" ? info.playlist.slice(0, 160).replace(/[\x00-\x1f]/g, "").trim() : "";
      yt.info = { ...info, chapters, playlist };
      if (info.isLive && !info.drm && info.liveManifest) {
        try {
          const url = new URL(info.liveManifest);
          if (url.protocol === "https:" && url.hostname.endsWith(".googlevideo.com") && !url.username && !url.password &&
              !url.port && url.pathname.startsWith("/api/manifest/hls")) {
            const key = mediaKey(url.href);
            await addMedia(sender.tab.id, {
              key, url: key, kind: "hls", live: true, mime: "application/vnd.apple.mpegurl",
              name: info.title || "", referer: sender.tab.url || "", time: Date.now(),
            });
          }
        } catch (e) {}
      }
      persist();
      if (changedVideo || chapters.length) changed(sender.tab.id);
      return { ok: true };
    }
    case "youtube-ad":
      if (sender.tab) {
        await restored;
        ytState(sender.tab.id).ad = !!msg.ad;
      }
      return { ok: true };
    // klippo:youtube-end
    case "link-click":
      lastClick = { url: msg.url, private: !!sender.tab?.incognito, origin: webAddress(sender.tab?.url || sender.url)?.origin, alt: !!msg.alt, shift: !!msg.shift, ctrl: !!msg.ctrl, ins: !!msg.ins, time: Date.now() };
      return { ok: true };
    case "keys-state":
      keysNow = { private: !!sender.tab?.incognito, alt: !!msg.alt, shift: !!msg.shift, ctrl: !!msg.ctrl, ins: !!msg.ins, time: Date.now() };
      return { ok: true };
    case "download-media":
      // content.js offers a <video src> before any request for it was seen.
      if (msg.url && sender.tab && /^https?:/i.test(msg.url)) {
        const key = await addElementMedia(sender.tab.id, { url: msg.url, pageUrl: msg.frameUrl, mime: msg.mime }, sender.frameId);
        if (!key) return { ok: false, error: "Play the original video to select its stream." };
        return downloadMedia(sender.tab.id, key, msg.frameUrl);
      }
      return downloadMedia(tabId, msg.key, msg.frameUrl, msg.poster, msg.videoOnly === true, msg.audioId);
    case "drm-info":
      if (!sender.tab) return { ok: false };
      rememberDrm(sender.tab.id, msg);
      return { ok: true };
    case "capture-diagnostics":
      if (sender.tab) return { ok: false };
      await restored;
      return diagnostics();
    case "recover-download":
      if (sender.tab) return { ok: false };
      return recoverDownload(msg.id);
    case "status": {
      let host;
      try {
        const resp = await sendToHost({ action: "ping" });
        host = { ok: resp?.status === "ok", message: resp?.message || "", build: resp?.extension_build || 0 };
      } catch (e) {
        host = { ok: false, message: String((e && e.message) || e) };
      }
      return { enabled: await isEnabled(), host, build: EXTENSION_BUILD };
    }
    case "set-enabled":
      await api.storage.local.set({ enabled: !!msg.enabled });
      if (!msg.enabled) await releaseTransfers();
      sendToHost({ action: "ping" }).catch(() => {});
      await refreshAllBadges();
      return { ok: true };
    case "klippo-drm-assist": {
      // The visible recorder tab asks the content script of the tab it shares
      // to switch the temporary DRM capture assist on or off.
      const fromExtension = !sender.tab || /^(?:chrome|moz)-extension:/i.test(sender.tab.url || sender.url || "");
      if (!fromExtension || !Number.isInteger(msg.tabId) || msg.tabId <= 0 || typeof msg.on !== "boolean") return { ok: false };
      try {
        await api.tabs.sendMessage(msg.tabId, { type: "klippo-drm-assist", on: msg.on });
        return { ok: true };
      } catch (e) {
        return { ok: false };
      }
    }
    case "klippo-recorder-target":
      return { ok: true };
    default:
      return { ok: false, error: "unknown message" };
  }
}

api.runtime.onMessage.addListener((msg, sender, sendResponse) => {
  if (!msg || typeof msg.type !== "string") return false;
  handleMessage(msg, sender).then(sendResponse, (e) => sendResponse({ ok: false, error: String((e && e.message) || e) }));
  return true;
});

// ---------------------------------------------------------------------------
// Toolbar badge and context menu
// ---------------------------------------------------------------------------

// The toolbar number counts the video/audio found on a page. It follows the
// same "Show video and audio" switch as the popup list: off by default, so the
// icon shows no count unless the user turns that switch on.
let showMediaBadge = false;
Promise.resolve(api.storage.local.get("showMedia"))
  .then((r) => {
    showMediaBadge = r.showMedia === true;
  })
  .catch(() => {});
api.storage.onChanged.addListener((changes, area) => {
  if (area === "local" && changes.enabled?.newValue === false) releaseTransfers().catch(() => {});
  if (area === "local" && changes.browserSites) updateBrowserSites(changes.browserSites.newValue);
  if (area === "local" && changes.showMedia) {
    showMediaBadge = changes.showMedia.newValue === true;
    refreshAllBadges();
  }
});

async function refreshBadge(tabId) {
  if (tabId === activeMenuTab || activeMenuTab === -1) {
    Promise.resolve(api.tabs.query({ active: true, lastFocusedWindow: true }))
      .then(([t]) => t && t.id === tabId && refreshVideoMenu(tabId))
      .catch(() => {});
  }
  const enabled = await isEnabled();
  const count = showMediaBadge ? visibleItems(tabId).filter((i) => !i.disabled).length : 0;
  try {
    await actionApi.setBadgeText({ tabId, text: count ? String(count) : enabled ? "" : "OFF" });
  } catch (e) {} // the tab is gone
}

async function refreshAllBadges() {
  const enabled = await isEnabled();
  actionApi.setBadgeText({ text: enabled ? "" : "OFF" });
  actionApi.setTitle({
    title: enabled ? "Klippo: downloads and videos on this page" : "Klippo: download capture is off",
  });
  await restored;
  for (const tabId of media.keys()) refreshBadge(tabId);
}

actionApi.setBadgeBackgroundColor({ color: "#2e7d32" });

const VIDEO_SLOTS = 10;

/** The browser menu items, as chosen in Klippo's Options. */
let menuBuilding = null;
function buildMenus(force) {
  const sig = JSON.stringify(hostConfig.menu);
  // Build one at a time and only after the restored signature is known, so a
  // wake never tears the menu down while another build is mid-flight, and an
  // unchanged menu is left in place instead of removed and made again.
  const run = Promise.resolve(menuBuilding)
    .catch(() => {})
    .then(() => restored)
    .then(() => {
      if (!force && sig === menuSignature) return; // the right menu is already there
      return Promise.resolve(api.contextMenus.removeAll()).then(() => {
        const m = hostConfig.menu;
        const pageContexts = ["page", "frame", "video", "audio"];
        if (m.download) {
          api.contextMenus.create({ id: "klippo-download", title: "Download with Klippo", contexts: ["link", "video", "audio", "image"] });
        }
        if (m.last_video) {
          api.contextMenus.create({ id: "klippo-last-video", title: "Download last requested video with Klippo", contexts: pageContexts });
        }
        if (m.videos) {
          api.contextMenus.create({ id: "klippo-videos", title: "Download videos with Klippo from 10 last requested", contexts: pageContexts });
          for (let i = 0; i < VIDEO_SLOTS; i++) {
            api.contextMenus.create({ id: `klippo-video-${i}`, parentId: "klippo-videos", title: "-", contexts: pageContexts, visible: false });
          }
        }
        if (m.all_links) {
          api.contextMenus.create({ id: "klippo-all-links", title: "Download all links with Klippo", contexts: ["page", "frame", "selection", "link"] });
        }
        activeMenuTab = -1;
        menuSignature = sig;
        if (sessionStore) sessionStore.set({ menuSig: sig }).catch(() => {});
      });
    })
    .catch(() => {});
  menuBuilding = run;
  return run;
}

/** Fills "10 last requested" with the streams of the tab in front. */
let activeMenuTab = -1;
function refreshVideoMenu(tabId) {
  if (!hostConfig.menu.videos) return;
  activeMenuTab = tabId;
  const items = visibleItems(tabId).filter((i) => !i.disabled).slice(0, VIDEO_SLOTS);
  for (let i = 0; i < VIDEO_SLOTS; i++) {
    const it = items[i];
    Promise.resolve(api.contextMenus.update(`klippo-video-${i}`, it ? { title: it.text, visible: true } : { visible: false })).catch(() => {});
  }
}

// Build on install, update and browser start — not on every service-worker
// wake. Chromium keeps the menu items across worker restarts, so rebuilding
// each wake only risks the removeAll/create race that dropped the menu.
api.runtime.onInstalled.addListener(() => buildMenus(true));
if (api.runtime.onStartup) api.runtime.onStartup.addListener(() => buildMenus(true));
loadConfig(true);

api.tabs.onActivated.addListener(({ tabId }) => refreshVideoMenu(tabId));

async function downloadAllLinks(tabId) {
  let links = [];
  try {
    links = (await api.tabs.sendMessage(tabId, { type: "klippo-collect-links" })) || [];
  } catch (e) {}
  if (!links.length) return;
  try {
    await sendToHost({ action: "batch", urls: links, private: await isIncognitoTab(tabId) });
  } catch (e) {
    console.warn("Klippo native host is not available.", e);
  }
}

api.contextMenus.onClicked.addListener(async (info, tab) => {
  const tabId = tab && tab.id;
  if (info.menuItemId === "klippo-all-links") return downloadAllLinks(tabId);
  if (info.menuItemId === "klippo-last-video" || String(info.menuItemId).startsWith("klippo-video-")) {
    await restored;
    const items = visibleItems(tabId).filter((i) => !i.disabled);
    const n = info.menuItemId === "klippo-last-video" ? 0 : Number(String(info.menuItemId).slice("klippo-video-".length));
    const item = items[n];
    if (item) {
      await downloadMedia(tabId, item.key, info.frameUrl || info.pageUrl, undefined, !!item.videoOnly);
    }
    return;
  }
  const url = info.linkUrl || info.srcUrl;
  if (info.menuItemId === "klippo-download" && !info.linkUrl && info.mediaType === "video" && (!url || /^blob:/i.test(url))) {
    // The URL is local to the player. Ask only the frame that opened this menu.
    if (Number.isInteger(tabId)) {
      await api.tabs.sendMessage(tabId, { type: "klippo-player-download" }, { frameId: info.frameId ?? 0 }).catch(() => {});
    }
    return;
  }
  if (!url || !/^(https?:|magnet:\?)/i.test(url)) return;
  if (info.srcUrl && !info.linkUrl && info.mediaType === "video") {
    await restored;
    const key = mediaKey(url);
    if (media.get(tabId)?.some(m => m.instagram && m.key === key)) {
      return downloadMedia(tabId, key, info.frameUrl || info.pageUrl);
    }
  }
  const icon = flaticonIcon(url);
  if (icon) {
    const page = icon.page || flaticonSource(icon, info.frameUrl || info.pageUrl || tab?.url);
    await api.tabs.create({ url: page, windowId: tab?.windowId });
    return;
  }
  const site = torUploadUrl(url);
  await sitesReady;
  const chosen = wantsBrowser(url, info.frameUrl, info.pageUrl, tab?.url);
  if ((site && /^\/(?:filedl|file)\/[\w-]+\/?$/i.test(site.pathname)) ||
      (/^https?:/i.test(url) && (temporaryLink(url) || routeMode(url, tab?.incognito) || chosen))) {
    // Opening a new tab can strip the selecting page's referrer.
    if (chosen && !routeMode(url, tab?.incognito)) rememberRoute(url, tab?.incognito, "chosen");
    await api.tabs.create({ url, windowId: tab?.windowId });
    return;
  }
  try {
    await sendToHost({
      action: "download",
      force: true,
      url,
      referer: info.frameUrl || info.pageUrl || (tab && tab.url) || "",
      private: !!tab?.incognito,
      cookies: await cookieHeader(url, !!(tab && tab.incognito)),
      user_agent: navigator.userAgent,
      media_type: extOf(url) === "m3u8" ? "hls" : "",
    });
  } catch (e) {
    console.warn("Klippo native host is not available.", e);
  }
});

refreshAllBadges();
