// Browser-owned downloads. This script is loaded before background.js and uses
// its API bindings only after registerTransfers() is called.
const browserRoutes = new Map();
const routeLookups = new Map();
let browserSites;
let sitesReady;
let captureGeneration = 0;
const adopting = new Map();
const recoveries = new Map();
const recentCaptures = [];
const speedSamples = new Map();
const transferInstance = globalThis.crypto?.randomUUID?.() || String(Date.now());
let progressPort = null;
let progressTimer = null;
let progressRunning = false;
let sessionWrites = Promise.resolve();

function webAddress(address) {
  if (!/^https?:\/\//i.test(address)) return null;
  try { return new URL(address); } catch { return null; }
}

// Remember only a navigation's origin and path for two minutes. Do not
// persist form data, signed query strings or the browsing history.
function route(address, incognito) {
  const u = webAddress(address);
  return u ? (incognito ? "private:" : "") + u.origin + u.pathname : "";
}

function rememberRoute(address, incognito, mode) {
  const key = route(address, incognito);
  if (!key || !mode) return;
  const now = Date.now();
  for (const [path, entry] of browserRoutes) {
    if (now - entry.time >= 120000) browserRoutes.delete(path);
    else break;
  }
  browserRoutes.delete(key);
  browserRoutes.set(key, { time: now, mode });
  if (browserRoutes.size > 64) browserRoutes.delete(browserRoutes.keys().next().value);
}

function routeMode(address, incognito) {
  if (!browserRoutes.size) return "";
  const key = route(address, incognito);
  const entry = browserRoutes.get(key);
  if (entry && Date.now() - entry.time < 120000) return entry.mode;
  browserRoutes.delete(key);
  return "";
}

// Match whole parameter names, never their values or a substring of a path.
function temporaryLink(address) {
  const u = webAddress(address);
  if (!u) return false;
  for (const key of u.searchParams.keys()) {
    if (/^(?:x-(?:amz|goog)-(?:signature|credential|security-token|expires)|signature|sig|expires?|expiry|exp|policy|key-pair-id|hdnea|hdnts|auth[_-]?key|(?:(?:access|download|one[_-]?time)[_-]?)?token)$/i.test(key)) return true;
  }
  return false;
}

function attachmentDisposition(value) {
  return /^\s*attachment\s*(?:;|$)/i.test(value);
}

// Called only for explicit attachments. A normal-looking URL can still
// depend on the current session. Inline video and page traffic stay separate.
function attachmentMode(details) {
  const { url, incognito } = details;
  if (flaticonRequest(url)) return "flaticon";
  if (torUploadRequest(details)) return "site";
  if (details.method === "POST") return "form";
  if (temporaryLink(url)) return "link";
  const prior = routeMode(url, incognito);
  if (prior) return prior;
  if (wantsBrowser(details.documentUrl, details.initiator, details.originUrl, url)) return "chosen";
  const sensitive = details.responseHeaders.some(h =>
    (/^cache-control$/i.test(h.name) && /(?:^|,)\s*(?:private|no-store)\s*(?:=|,|$)/i.test(h.value)) ||
    (/^vary$/i.test(h.name) && /(?:^|,)\s*(?:cookie|authorization)\s*(?:,|$)/i.test(h.value))
  );
  return sensitive ? "session" : "";
}

// Flaticon generates the download from the icon page. A second request to
// /download/icon/<id> can return 403 even when the browser already has the PNG.
function flaticonIcon(address) {
  if (!/^https?:\/\/(?:www\.)?flaticon\.com\.?(?:[:/]|$)/i.test(address)) return null;
  const url = webAddress(address);
  if (!url || url.username || url.password || !/^(?:www\.)?flaticon\.com\.?$/i.test(url.hostname)) return null;
  const request = /^\/download\/icon\/(\d+)\/?$/.exec(url.pathname);
  if (request) return { id: request[1], origin: url.origin + "/" };
  const page = /^\/free-(?:animated-)?icon\/[\w-]+_(\d+)\/?$/.exec(url.pathname);
  return page ? { id: page[1], page: url.origin + url.pathname } : null;
}

function flaticonRequest(address) {
  const icon = flaticonIcon(address);
  return icon?.page ? null : icon;
}

// Retain a matching public page only. Never replay the download endpoint
// or pass through a search query, a signed CDN URL or an unrelated referrer.
function flaticonSource(icon, referrer) {
  const source = flaticonIcon(referrer);
  return source?.page && source.id === icon?.id ? source.page : icon?.origin || "https://www.flaticon.com/";
}

function transferMode(item) {
  if (flaticonRequest(item.url) || flaticonRequest(item.finalUrl)) return "flaticon";
  if (torUploadSource(item)) return "site";
  if (/^(blob|data):/i.test(item.finalUrl || item.url)) return "local";
  return routeMode(item.url, item.incognito) || routeMode(item.finalUrl, item.incognito) ||
    (temporaryLink(item.url) || temporaryLink(item.finalUrl) ? "link" : "");
}

function updateBrowserSites(sites) {
  browserSites = new Set(Array.isArray(sites) ? sites : []);
  for (const [key, entry] of browserRoutes) {
    if (entry.mode === "chosen") browserRoutes.delete(key);
  }
}

function wantsBrowser(...addresses) {
  return !!browserSites?.size && addresses.some(address => browserSites.has(webAddress(address)?.hostname));
}

// Some webRequest events identify the tab but omit its privacy flag.
// Share the lookup across a redirect chain so the callbacks stay in order.
// Forget it immediately afterwards. No tab IDs go into session storage.
function resolveRouteContext(details, ready) {
  if (!browserSites) {
    sitesReady.then(() => ready(details));
    return false;
  }
  if (typeof details.incognito === "boolean" || !(details.tabId >= 0)) return true;
  const tabId = details.tabId;
  let lookup = routeLookups.get(tabId);
  if (!lookup) {
    lookup = api.tabs.get(tabId).then(tab => !!tab.incognito).catch(() => null);
    routeLookups.set(tabId, lookup);
    lookup.then(() => routeLookups.delete(tabId));
  }
  lookup.then(incognito => {
    if (incognito !== null) ready({ ...details, incognito });
  });
  return false;
}

// A redirect can lose both the original URL and its referrer. Handle the
// first events on worker startup in order, after the host list is available.
function followNavigation(details) {
  if (details.method !== "POST" && !details.redirectUrl && browserSites?.size === 0) return;
  if (!resolveRouteContext(details, followNavigation)) return;
  const { url, incognito, redirectUrl } = details;
  let mode = details.method === "POST" ? "form" : routeMode(url, incognito);
  if (!mode && redirectUrl) {
    if (flaticonRequest(url)) mode = "flaticon";
    else if (torUploadRequest(details)) mode = "site";
    else if (temporaryLink(url)) mode = "link";
  }
  if (!mode && wantsBrowser(details.documentUrl, details.originUrl, details.initiator, url)) mode = "chosen";
  if (mode) rememberRoute(redirectUrl || url, incognito, mode);
}

function importSource(item, intent) {
  const address = item.finalUrl || item.url || "";
  if (intent.mode === "flaticon") return flaticonSource(flaticonRequest(item.url) || flaticonRequest(item.finalUrl), item.referrer);
  if (intent.mode === "site" || intent.torUpload) return torUploadSource(item) || "https://torupload.com/";
  if (intent.mode === "local" || !intent.mode) {
    if (/^data:/i.test(address)) return address.split(",", 1)[0].slice(0, 80);
    return /^blob:/i.test(address) ? address : "";
  }
  const site = webAddress(item.referrer) || webAddress(item.url) || webAddress(address);
  return site ? site.origin + "/" : "";
}

function saveTransfers() {
  if (!sessionStore) return Promise.resolve();
  sessionWrites = sessionWrites.then(() => sessionStore.set({
    browserImports: Object.fromEntries(adopting),
    browserRecovery: Object.fromEntries(recoveries),
    captureLog: recentCaptures.slice(),
  })).catch(() => {});
  return sessionWrites;
}

function restoreTransfers(saved) {
  for (const [id, intent] of Object.entries(saved.browserImports || {})) adopting.set(Number(id), intent);
  for (const [id, entry] of Object.entries(saved.browserRecovery || {}).slice(-8)) recoveries.set(Number(id), entry);
  recentCaptures.push(...(saved.captureLog || []).slice(0, 6));
}

const reasons = {
  off: "Capture is switched off.",
  prevented: "A shortcut kept this file in the browser.",
  player: "Automatic capture from media players is off.",
  ignored: "A site exception or file type setting excluded this download.",
  page: "The site returned a web page. Complete the site's steps and try the final download button.",
  local: "The browser is saving a file generated by a page.",
  flaticon: "The browser is saving the Flaticon icon. Klippo will import the finished file.",
  site: "This site needs the original browser download. Klippo will import the file when it finishes.",
  form: "The browser is completing a form download. Klippo will import the saved file.",
  link: "The browser is saving a temporary link. Klippo will import the saved file.",
  session: "This attachment depends on the browser session. Klippo will import the saved file.",
  chosen: "Your setting for this site lets the browser finish before Klippo imports the file.",
  imported: "Klippo confirmed the saved file was imported.",
  unconfirmed: "The desktop app did not confirm the import. Check Klippo before trying again.",
  handed: "Sent a direct download to Klippo.",
  uncanceled: "Klippo accepted the link but could not confirm browser cancellation. Check both downloads.",
  kept: "The browser finished during handoff. Its copy is still available in Downloads.",
  offline: "Klippo could not be reached. The browser kept the download.",
  failed: "Klippo could not import the file. Check the destination folder and available disk space.",
  missing: "The saved file is unavailable or changed. Check your browser's downloads.",
  interrupted: "The download stopped. Check your connection and resume in the browser, or try the site's download button again.",
  resumed: "Resumed in the browser. Klippo will import the completed file.",
  rejected: "Klippo declined the request. Check the download settings or try the original page.",
};

function logCapture(code, privateItem) {
  if (privateItem || !reasons[code]) return;
  recentCaptures.unshift({ code, time: Date.now() });
  recentCaptures.length = Math.min(6, recentCaptures.length);
  saveTransfers();
  Promise.resolve(api.runtime.sendMessage({ type: "klippo-captures-changed" })).catch(() => {});
}

async function diagnostics() {
  const actions = [];
  for (const [id, e] of [...recoveries].reverse()) {
    const [item] = await api.downloads.search({ id }).catch(() => []);
    if (!matchesDownload(e.intent, item) || item.incognito) continue;
    const kind = recoveryAction(item);
    if (!kind || recoveries.get(id) !== e) continue;
    actions.push({ id, kind, filename: baseName(item.filename) || "Browser download", time: e.time });
  }
  return {
    recent: recentCaptures.map(e => ({ time: e.time, text: reasons[e.code] })),
    actions,
  };
}

function rememberFailure(id, intent, kind) {
  if (intent.private) return;
  recoveries.delete(id);
  recoveries.set(id, { kind, time: Date.now(), intent });
  if (recoveries.size > 8) recoveries.delete(recoveries.keys().next().value);
  saveTransfers();
}

// Events are hints. The browser can have resumed or finished the download
// between an interruption, a failed lookup and opening the popup.
function recoveryAction(item) {
  if (item.state === "complete" && item.exists !== false && item.filename) return "import";
  if (item.state === "interrupted" && item.canResume) return "resume";
  return "";
}

async function recoverDownload(id) {
  await restored;
  const entry = recoveries.get(id);
  if (!entry || !(await isEnabled())) return { ok: false, error: "Enable capture and check the browser download." };
  if (entry !== recoveries.get(id)) return { ok: false, error: "Already handled." };
  const intent = entry.intent;
  let item;
  try { [item] = await api.downloads.search({ id }); }
  catch { return { ok: false, error: "Browser download lookup failed. Try again." }; }
  if (entry !== recoveries.get(id)) return { ok: false, error: "Already handled." };
  recoveries.delete(id);
  if (!matchesDownload(intent, item) || item.incognito) {
    logCapture("missing", false);
    return { ok: false, error: reasons.missing };
  }
  if (recoveryAction(item) === "import") {
    adopting.set(id, intent);
    return finishAdoption(id, "complete");
  }
  if (recoveryAction(item) === "resume" || item.state === "in_progress") {
    adopting.set(id, intent);
    await saveTransfers();
    if (adopting.get(id) !== intent) return { ok: false, error: "Already handled." };
    try {
      if (item.state === "interrupted") await api.downloads.resume(id);
      if (adopting.get(id) === intent) {
        logCapture("resumed", false);
        scheduleProgress();
      }
      return { ok: true };
    } catch {
      if (adopting.get(id) !== intent) return { ok: false, error: "Already handled." };
      adopting.delete(id);
      rememberFailure(id, intent, "resume");
      return { ok: false, error: reasons.interrupted };
    }
  }
  logCapture("missing", false);
  return { ok: false, error: reasons.missing };
}

// The user can also resume a failed job in the browser's own downloads page.
// Follow only a previously tracked job, even if its completion arrives first.
async function followResume(id) {
  await restored;
  const entry = recoveries.get(id);
  if (entry?.kind !== "resume" || !(await isEnabled())) return;
  const [item] = await api.downloads.search({ id });
  if (recoveries.get(id) !== entry || !matchesDownload(entry.intent, item) || item.incognito) return;
  if (item.state !== "in_progress" && item.state !== "complete") return;
  recoveries.delete(id);
  adopting.set(id, entry.intent);
  logCapture("resumed", false);
  await saveTransfers();
  if (item.state === "complete") return finishAdoption(id, "complete");
  scheduleProgress();
}

// Firefox supplies Date objects. Chromium and session storage use strings.
function downloadStart(value) {
  if (!value) return "";
  const date = new Date(value);
  return Number.isFinite(date.getTime()) ? date.toISOString() : String(value);
}

function matchesDownload(intent, item) {
  return !!item && !!intent.private === !!item.incognito &&
    (!intent.start || downloadStart(intent.start) === downloadStart(item.startTime));
}

async function releaseTransfers() {
  ++captureGeneration;
  await restored;
  adopting.clear();
  recoveries.clear();
  speedSamples.clear();
  clearTimeout(progressTimer);
  progressTimer = null;
  sendProgress([]);
  await saveTransfers();
}

// Browser download events do not fire for each byte. Poll only while there is
// a transfer, and share one native messaging port for the whole batch.
function progressRow(item, intent, now) {
  const received = Number.isSafeInteger(item.bytesReceived) && item.bytesReceived >= 0 ? item.bytesReceived : 0;
  const prev = speedSamples.get(item.id);
  const delta = prev && now - prev.time;
  const speed = !item.paused && delta > 0 && received >= prev.bytes ? Math.round(1000 * (received - prev.bytes) / delta) : 0;
  speedSamples.set(item.id, { time: now, bytes: received });
  const hidden = !!(intent.private || item.incognito);
  return {
    private: hidden, filename: hidden ? "" : baseName(item.filename).slice(0, 128),
    received, total: Number.isSafeInteger(item.totalBytes) && item.totalBytes > 0 ? item.totalBytes : null,
    speed, paused: !!item.paused,
  };
}

function scheduleProgress() {
  if (!hostConfig.build || progressRunning || progressTimer !== null || !adopting.size) return;
  progressTimer = setTimeout(reportProgress, 1000);
}

function sendProgress(files) {
  if (!progressPort && !files.length) return;
  try {
    if (!progressPort) {
      const port = api.runtime.connectNative(HOST);
      port.onMessage?.addListener(message => {
        if (message?.message === "idle" && port !== progressPort) port.disconnect();
      });
      port.onDisconnect.addListener(() => {
        if (progressPort === port) progressPort = null;
        void api.runtime.lastError;
      });
      progressPort = port;
    }
    progressPort.postMessage({
      action: "browser-progress", browser_activity: { instance: transferInstance, browser: hostConfig.browser, files },
    });
    if (!files.length) {
      const port = progressPort;
      progressPort = null;
      // Let the host process the final empty snapshot before closing its pipe.
      if (!port.onMessage) port.disconnect();
      else setTimeout(() => { try { port.disconnect(); } catch {} }, 3000);
    }
  } catch {
    progressPort = null; // A later tick can reconnect.
  }
}

async function reportProgress() {
  progressTimer = null;
  if (progressRunning) return;
  progressRunning = true;
  try {
    if (!(await isEnabled())) return await releaseTransfers();
    const files = [];
    for (const [id, intent] of [...adopting]) {
      let item;
      try { [item] = await api.downloads.search({ id }); }
      catch { continue; } // A single busy browser job must not stall the batch.
      if (adopting.get(id) !== intent) continue;
      if (!matchesDownload(intent, item)) {
        await finishAdoption(id, "erased");
      } else if (item.state === "complete" || item.state === "interrupted") {
        // An import to another drive can take minutes. Other downloads
        // should keep reporting progress while this one is being copied.
        finishAdoption(id, item.state).catch(() => {});
      } else if (files.length < 64) {
        files.push(progressRow(item, intent, Date.now()));
      }
    }
    sendProgress(adopting.size ? files : []);
  } catch {
    // A transient API error leaves the pending import in session storage.
  } finally {
    progressRunning = false;
    scheduleProgress();
  }
}

async function trackBrowserDownload(item, mode, force, generation) {
  const intent = { mode, private: !!item.incognito, force, start: downloadStart(item.startTime) };
  // Some browsers have no suggested name at this point. Apply the file
  // type filter to the final name instead of prematurely excluding it.
  if (hostConfig.build && item.filename) {
    const source = importSource(item, intent);
    try {
      const decision = await sendToHost({
        action: "check-capture", url: source, referer: mode === "local" ? webAddress(item.referrer)?.origin || "" : source,
        filename: baseName(item.filename), mime: item.mime || "", force, private: intent.private,
      });
      if (decision?.status === "ignored") {
        logCapture("ignored", intent.private);
        return;
      }
    } catch {} // Try the native host again at completion.
  }
  if (generation !== captureGeneration) return;
  recoveries.delete(item.id);
  adopting.set(item.id, intent);
  logCapture(mode, intent.private);
  await saveTransfers();
  scheduleProgress();
  const [now] = await api.downloads.search({ id: item.id }).catch(() => []);
  if (adopting.get(item.id) !== intent) return;
  if (now && !matchesDownload(intent, now)) await finishAdoption(item.id, "erased");
  else if (now?.state === "complete" || now?.state === "interrupted") await finishAdoption(item.id, now.state);
}

async function finishAdoption(id, state) {
  await restored;
  if (state === "erased" && recoveries.delete(id)) {
    await saveTransfers();
    Promise.resolve(api.runtime.sendMessage({ type: "klippo-captures-changed" })).catch(() => {});
  }
  const intent = adopting.get(id);
  if (!intent && state === "complete") return followResume(id);
  if (!intent) return { ok: false, error: reasons.missing };
  // Leave the intent visible during lookups so an overlapping completion
  // or erase can still win. Claim it exactly once before sending the file.
  const generation = captureGeneration;
  let item, enabled = false, lookupFailed = false;
  if (state !== "erased") {
    try {
      enabled = await isEnabled();
      if (enabled) [item] = await api.downloads.search({ id });
    } catch {
      lookupFailed = true;
    }
  }
  if (adopting.get(id) !== intent || generation !== captureGeneration) return { ok: false, error: "Already handled." };
  if (matchesDownload(intent, item) && item.state === "in_progress") {
    scheduleProgress();
    return { ok: true };
  }
  adopting.delete(id);
  speedSamples.delete(id);
  if (!adopting.size) {
    clearTimeout(progressTimer);
    progressTimer = null;
    sendProgress([]);
  }
  const fail = (code, action) => {
    if (action && generation === captureGeneration && !adopting.has(id)) rememberFailure(id, intent, action);
    logCapture(code, intent.private);
    return { ok: false, error: reasons[code] };
  };
  const saved = saveTransfers();
  if (state === "erased") {
    await saved;
    return { ok: false };
  }
  if (lookupFailed) return fail("missing", state === "complete" ? "import" : "resume");
  if (!enabled) return fail("off");
  if (!matchesDownload(intent, item)) return fail("missing");
  if (item.state === "interrupted") return fail("interrupted", item.canResume ? "resume" : null);
  if (item.state !== "complete" || !item.filename || item.exists === false) return fail("missing");
  const source = importSource(item, intent);
  if (!source) return fail("missing");
  if (isSavedPage(item)) return fail("page");
  await saved;
  if (generation !== captureGeneration) return fail("off");
  let resp;
  try {
    resp = await sendToHost({
      action: "adopt", path: item.filename, filename: baseName(item.filename), mime: item.mime || "", force: intent.force,
      private: intent.private, url: source, referer: intent.mode === "local" ? webAddress(item.referrer)?.origin || "" : source,
      ...(Number.isSafeInteger(item.fileSize) && item.fileSize > 0 ? { file_size: item.fileSize } : {}),
    });
  } catch {
    return fail("offline", "import");
  }
  if (resp?.status === "ignored") return fail("ignored");
  if (resp?.status === "webpage") return fail("page");
  if (resp?.status !== "ok") return fail("failed", "import");
  if (resp.imported !== true) return fail("unconfirmed"); // Legacy hosts confirm delivery only.
  logCapture("imported", intent.private);
  try {
    const [original] = await api.downloads.search({ id });
    if (matchesDownload(intent, original) && original.state === "complete" && original.filename === item.filename) {
      await api.downloads.erase({ id });
    }
  } catch {} // Never repeat a successful move.
  return { ok: true };
}

function registerTransfers() {
  sitesReady = api.storage.local.get("browserSites").catch(() => ({})).then(({ browserSites: sites }) => {
    if (!browserSites) updateBrowserSites(sites);
  });
  const pages = { urls: ["http://*/*", "https://*/*"], types: ["main_frame", "sub_frame"] };
  api.webRequest.onBeforeRequest.addListener(followNavigation, pages, api.downloads.onDeterminingFilename ? [] : ["blocking"]);
  api.webRequest.onBeforeRedirect.addListener(followNavigation, {
    ...pages, types: [...pages.types, "other", "xmlhttprequest"],
  });
  api.downloads.onChanged.addListener(({ id, state }) => {
    if (state?.current === "in_progress") return followResume(id).catch(() => {});
    if (state?.current === "complete" || state?.current === "interrupted") {
      return finishAdoption(id, state.current).catch(() => {});
    }
  });
  api.downloads.onErased.addListener(id => finishAdoption(id, "erased").catch(() => {}));
}
