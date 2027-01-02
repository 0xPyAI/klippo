// Toolbar popup. Keep a row's focus and download feedback across live stream updates.
const api = globalThis.browser ?? globalThis.chrome;
const byId = (id) => document.getElementById(id);
const enabledBox = byId("enabled");
const showMediaBox = byId("showMedia");
const hostLabel = byId("host");
const list = byId("list");
const rows = new Map();
let tabId = null;
let siteHost = "";
let sitePreference = null;
let quickKey = null;
let latestItems = [];
let suggestions = [];
let receivedUpdate = false;
let scan = {};
let scanning = false, stopped = false;
let scanVersion = 0;
const PAGE_SIZE = 8;
let shown = PAGE_SIZE;

async function send(message) {
  try {
    return await api.runtime.sendMessage(message);
  } catch (e) {
    return { ok: false, error: e.message || String(e) };
  }
}

function showError(message) {
  byId("error").textContent = message;
  byId("error").hidden = !message;
}

function describeButton(row) {
  const { item, button, sending, error } = row;
  const action = sending ? (item.hint ? "Checking…" : "Sending…") :
    item.disabled ? "Unavailable" : error ? "Retry" : item.hint ? "Check" : "Download";
  button.disabled = sending || !!item.disabled;
  button.querySelector("span").textContent = action;
  button.setAttribute("aria-label", [action, row.title, item.text].filter(Boolean).join(" "));
  row.select.disabled = sending;
  const feedback = row.node.querySelector(".error");
  feedback.textContent = error;
  feedback.hidden = !error;
}

function audioPicker(row, tracks) {
  const { select } = row;
  select.hidden = !tracks?.length;
  const signature = JSON.stringify(tracks?.map(t => [t.id, t.label, t.disabled]));
  if (signature !== row.options) {
    row.options = signature;
    select.replaceChildren();
    for (const track of tracks || []) {
      const option = document.createElement("option");
      option.value = track.id;
      option.textContent = track.label;
      option.disabled = !!track.disabled;
      select.append(option);
    }
  }
  if (select.hidden) { row.audioId = undefined; return; }
  if (!tracks.some(t => t.id === row.audioId)) row.audioId = undefined;
  const selected = tracks.find(t => t.id === row.audioId) || tracks.find(t => t.checked) || tracks.find(t => t.selected) || tracks[0];
  select.value = selected.id;
  select.setAttribute("aria-label", "Audio track for " + (row.title || row.item.text));
  return selected;
}

// Keep a checked pair usable while the user chooses a different language.
// Only an explicit second Check can switch to an unchecked soundtrack.
function paintRow(row, source, hint, index) {
  const { node } = row;
  row.source = source;
  row.hint = hint;
  row.index = index;
  row.title = source.title || hint?.title || (source.hint ? "Page video " + (index + 1) : "");
  const inline = !source.hint && !source.tracks && hint?.tracks?.some(t => t.checked);
  const tracks = inline ? hint.tracks : source.tracks;
  const selected = audioPicker(row, tracks);
  let item = source;
  if (inline && !selected.checked) item = hint;
  else if (source.tracks && !source.hint && selected) {
    item = { ...source, text: selected.text, disabled: selected.disabled, note: selected.note };
  }
  row.item = item;
  node.classList.toggle("audio", item.text.startsWith("Audio only"));
  node.classList.toggle("suggestion", !!item.hint);
  const title = node.querySelector(".title");
  title.textContent = title.title = row.title;
  title.hidden = !row.title;
  const image = node.querySelector(".preview");
  const preview = hint?.preview || item.preview;
  image.hidden = !preview || preview.length > 12000 || !/^data:image\/jpeg;base64,\/9j\/[a-zA-Z0-9+/]+=*$/.test(preview);
  if (image.hidden) image.removeAttribute?.("src");
  else if (image.src !== preview) image.src = preview;
  node.querySelector("strong").textContent = item.text;
  const sub = node.querySelector(".sub");
  try { sub.textContent = new URL(item.url).hostname; }
  catch { sub.textContent = ""; }
  sub.title = sub.textContent;
  const note = node.querySelector(".note");
  note.textContent = item.hint && !inline ? "" : item.note || "";
  note.hidden = !note.textContent;
  describeButton(row);
}

function createRow(item) {
  const node = byId("stream").content.firstElementChild.cloneNode(true);
  const button = node.querySelector("button");
  const select = node.querySelector(".track");
  const row = { item, node, button, select, sending: false, error: "" };
  select.addEventListener("change", () => {
    row.audioId = select.value;
    row.error = "";
    paintRow(row, row.source, row.hint, row.index);
  });
  node.querySelector(".preview").addEventListener("error", e => { e.target.hidden = true; });
  button.addEventListener("click", async () => {
    row.sending = true;
    row.error = "";
    describeButton(row);
    if (row.item.hint) {
      scanVersion++;
      const checked = row.item;
      const result = await send({ type: "check-page-video", tabId, key: checked.key, page: checked.page, audioId: row.audioId });
      row.sending = false;
      if (result?.ok && Array.isArray(result.items)) {
        if (checked.tracks) {
          for (const t of checked.tracks) t.checked = row.audioId ? t.id === row.audioId : t.selected;
        }
        render(result.items);
      } else {
        row.error = result?.error || "Play the video on the page to check it.";
        describeButton(row);
      }
      return;
    }
    const response = await send({ type: "download-media", tabId, key: row.item.key,
      audioId: row.item.tracks ? row.audioId : undefined, videoOnly: row.item.videoOnly });
    if (response?.ok) {
      window.close();
      return;
    }
    row.sending = false;
    row.error = response?.error || "Klippo did not take the download.";
    describeButton(row);
  });
  return row;
}

function render(items) {
  latestItems = items;
  const protectedVideo = !!scan.protected || items.some(item => item.encrypted);
  byId("record").disabled = false;
  byId("canvas").hidden = byId("canvasHint").hidden = protectedVideo || tabId === null;
  byId("recordLabel").textContent = "Record a tab";
  const first = items[0];
  const matched = new Map(suggestions.map(i => [i.url, i]));
  const seen = new Set(items.flatMap(i => [i.url, i.masterUrl, i.requestUrl]));
  items = items.concat(suggestions.filter(i => !seen.has(i.url)));
  const total = items.length;
  items = items.slice(0, shown);
  const preset = sitePreference?.preset;
  const audioOnly = first?.audioOnly || first?.text?.startsWith("Audio only");
  quickKey = preset && first && !first.tracks && !matched.get(first.url)?.tracks && !first.disabled && !first.videoOnly && (preset.quality === "Audio") === !!audioOnly ? first.key : null;
  byId("quick").hidden = !quickKey;
  if (quickKey) byId("quickLabel").textContent = "Download · " + first.text;
  const focused = document.activeElement;
  const keys = new Set(items.map((item) => item.key));
  for (const [key, row] of rows) {
    if (!keys.has(key)) {
      row.node.remove();
      rows.delete(key);
    }
  }
  items.forEach((item, index) => {
    const row = rows.get(item.key) || createRow(item);
    rows.set(item.key, row);
    const { node } = row;
    const hint = matched.get(item.url) || matched.get(item.masterUrl) || matched.get(item.requestUrl);
    paintRow(row, item, hint, index);
    if (node !== list.children[index]) list.insertBefore(node, list.children[index] || null);
  });
  byId("count").textContent = String(total);
  byId("more").hidden = total <= shown;
  byId("more").textContent = "Show " + Math.min(PAGE_SIZE, Math.max(0, total - shown)) + " more (" + items.length + " of " + total + ")";
  explainDetection(total, total - latestItems.length, protectedVideo);
  list.hidden = items.length === 0;
  byId("empty").hidden = items.length > 0;
  // Moving an existing node with insertBefore can blur its button.
  if (focused && focused !== document.activeElement && list.contains(focused)) focused.focus({ preventScroll: true });
}

function explainDetection(total, hints, protectedVideo) {
  const count = (n, label) => (n || 0) + " " + label + (n === 1 ? "" : "s");
  byId("scanCount").textContent = [count(scan.players, "player"), count(hints, "suggestion")].join(" · ");
  let help;
  if (protectedVideo) help = "Protected playback detected. Klippo cannot download it. Record a tab can capture it with DRM capture assist.";
  else if (scan.restricted) help = "Page scanning is unavailable here. Open the original video page or use the site’s download button.";
  else if (scan.excluded) help = "This site is excluded. Review your video panel exceptions in Klippo and reload the page.";
  else if (scan.dedicated) help = "YouTube uses its own player menu. Open the video and start playback, or paste its page link in Klippo.";
  else if (scan.connected === false && !scan.frames) help = "The page did not respond. Allow site access for Klippo, reload the tab and try again.";
  else if (scan.live) help = "This player uses a live media source without a file link. Use the site’s save option if available.";
  else if (scan.pending) help = "Klippo is checking a stream. Keep playback running while the list refreshes.";
  else if (hints) help = "Check verifies a page link without starting a download. If it requires a login, play the video on the site.";
  else if (scan.segments || scan.blob) help = "The player uses temporary media or stream segments. Start playback and change quality to reveal a full stream.";
  else if (scan.previews) help = "Only previews have appeared. Play the full video to find its download link.";
  else if (scan.waiting) help = "The player has not loaded a video yet. Press play and wait for the list to refresh.";
  else if (scan.hidden) help = "Some page links could not be checked safely. Use the original player’s download button.";
  else if (total) help = "Only media seen on this page is listed. To find another quality, select it in the player.";
  else if (scan.players) help = "Play the video for a few seconds. For an embedded player, try opening the original video page.";
  else help = "No player found. Open the video, scroll it into view and press play.";
  byId("emptyHelp").textContent = help;
  const inspected = scan.frames > 1 ? count(scan.frames - 1, "embedded frame") + " checked. " : "";
  byId("scanHelp").textContent = inspected + (total ? help + " " : "") +
    "This list refreshes while Show media is open. Up to 32 page suggestions can appear at a time.";
}

async function loadSuggestions() {
  if (stopped || scanning || document.hidden || tabId === null || !showMediaBox.checked ||
      [...rows.values()].some(row => row.sending)) return;
  const revision = ++scanVersion;
  scanning = byId("refresh").disabled = true;
  try {
    const response = await send({ type: "page-suggestions", tabId });
    if (stopped || revision !== scanVersion || !showMediaBox.checked) return;
    scan = response?.diagnostics || { connected: !response?.error };
    suggestions = Array.isArray(response?.items) ? response.items.filter(i => i.hint) : [];
    render(latestItems);
  } finally {
    scanning = byId("refresh").disabled = false;
  }
}

byId("refresh").addEventListener("click", loadSuggestions);
byId("more").addEventListener("click", () => {
  const start = shown;
  shown += PAGE_SIZE;
  render(latestItems);
  const next = list.children[start];
  next?.scrollIntoView?.({ block: "nearest" });
  next?.querySelector("button").focus?.({ preventScroll: true });
});
const refreshTimer = window.setInterval?.(loadSuggestions, 4000);
window.addEventListener?.("pagehide", () => {
  stopped = true;
  window.clearInterval?.(refreshTimer);
  suggestions = [];
});

async function loadMedia() {
  const [tab] = await api.tabs.query({ active: true, currentWindow: true });
  tabId = tab?.id ?? null;
  try {
    const url = new URL(tab?.url);
    if (/^https?:$/.test(url.protocol) && !tab.incognito) {
      siteHost = url.hostname;
      const { browserSites } = await api.storage.local.get("browserSites");
      byId("browserSite").textContent = "Then import files from " + siteHost;
      byId("browserMode").checked = Array.isArray(browserSites) && browserSites.includes(siteHost);
      byId("browserMode").disabled = false;
      byId("browserSiteRow").hidden = false;
    }
    if (/^https?:$/.test(url.protocol) && /(^|\.)torupload\.com\.?$/i.test(url.hostname)) {
      byId("captureHint").textContent = "TorUpload files appear in Klippo after your browser finishes saving them.";
    } else if (/^https?:$/.test(url.protocol) && /^(?:www\.)?flaticon\.com\.?$/i.test(url.hostname)) {
      byId("captureHint").textContent = "Use Download on the Flaticon icon page. Your browser saves the file before Klippo imports it.";
    }
  } catch {} // The browser can omit the address for a restricted tab.
  const media = await send({ type: "get-media", tabId });
  if (media?.site) showPreset(media.site);
  // New media can arrive while the initial request is in flight.
  render(receivedUpdate ? latestItems : media?.items || []);
}

function showPreset(site) {
  sitePreference = site;
  byId("presets").hidden = false;
  byId("presetName").textContent = " · " + site.host + (site.preset ? " · Saved" : "");
  byId("quality").value = site.preset?.quality || site.quality || "Best";
  byId("container").value = site.preset?.format || "Any";
  byId("languages").value = site.preset?.languages || "";
  byId("resetPreset").disabled = !site.preset;
}

async function editPreset(reset) {
  if (!sitePreference) return;
  const preset = reset ? null : {
    quality: byId("quality").value, format: byId("container").value, languages: byId("languages").value.trim(),
  };
  showError("");
  byId("savePreset").disabled = byId("resetPreset").disabled = true;
  const response = await send({ type: "save-preset", tabId, host: sitePreference.host, preset });
  byId("savePreset").disabled = false;
  if (!response?.ok) {
    byId("resetPreset").disabled = !sitePreference.preset;
    showError(response?.error || "Could not save this preset.");
    return;
  }
  showPreset({ ...sitePreference, preset });
  byId("presets").open = false;
  for (const row of rows.values()) row.audioId = undefined;
  render(response.items || []);
  await loadSuggestions();
}

byId("canvas").addEventListener("click", async e => {
  if (!e.isTrusted || byId("canvas").hidden || tabId === null) return;
  try {
    const result = await api.tabs.sendMessage(tabId, { type: "klippo-select-canvas" });
    if (result?.ok) window.close();
    else showError("Canvas recording is unavailable here. Check site exclusions, WebM and protected playback.");
  } catch {
    showError("Cannot select a canvas on this page. Reload the page and try again.");
  }
});

byId("record").addEventListener("click", async () => {
  if (byId("record").disabled) return;
  try {
    const page = api.runtime.getURL("recorder.html");
    const url = tabId === null ? page : page + "?tab=" + encodeURIComponent(String(tabId));
    // Return to a recorder already open in this window. Never forward the
    // page address or start sharing from the transient popup.
    const open = (await api.tabs.query({ currentWindow: true })).find(t => (t.url || "").split("?")[0] === page);
    if (open) {
      await api.tabs.update(open.id, { active: true });
      // Tell the recorder which tab the user opened it from, without
      // interrupting a recording that is already running.
      Promise.resolve(api.runtime.sendMessage({ type: "klippo-recorder-target", tabId })).catch(() => {});
    } else {
      await api.tabs.create({ url });
    }
    window.close();
  } catch {
    showError("Could not open the recorder. Reopen Klippo and try again.");
  }
});

byId("savePreset").addEventListener("click", () => editPreset(false));
byId("resetPreset").addEventListener("click", () => editPreset(true));
byId("quick").addEventListener("click", async () => {
  if (!quickKey) return;
  byId("quick").disabled = true;
  showError("");
  const response = await send({ type: "download-media", tabId, key: quickKey });
  byId("quick").disabled = false;
  if (response?.ok) window.close();
  else showError(response?.error || "Klippo could not start this download.");
});

async function loadSettings() {
  const store = await api.storage.local.get("showMedia");
  showMediaBox.checked = store.showMedia === true;
  showMediaBox.disabled = false;
  byId("media").hidden = !showMediaBox.checked;
}

async function loadStatus() {
  const status = await send({ type: "status" });
  enabledBox.checked = status?.enabled !== false;
  enabledBox.disabled = false;
  const connected = status?.host?.ok;
  hostLabel.textContent = connected ? "Connected" : "Offline";
  hostLabel.setAttribute("aria-label", connected ? "Connected to Klippo" : "Klippo is offline");
  hostLabel.className = connected ? "ok" : "err";
  hostLabel.title = status?.host?.message || status?.error || "";
  byId("hint").hidden = !!connected;
  const update = byId("update");
  const desktop = status?.host?.build || 0;
  update.hidden = !connected || !status?.build || status.build === desktop;
  if (!update.hidden) {
    update.textContent = status.build < desktop
      ? "A newer extension is bundled with Klippo. Download it from Browser integration, extract it and reload."
      : desktop ? "This extension is newer than the copy bundled with Klippo."
        : "Update Klippo for live progress and confirmed imports.";
  }
  if (status?.build) hostLabel.title += " · Extension build " + status.build;
}

let activityRequest = 0;
async function loadActivity() {
  const seq = ++activityRequest;
  const response = await send({ type: "capture-diagnostics" });
  if (seq !== activityRequest || !response?.recent) return;
  byId("latest").textContent = response.recent[0]?.text || "No recent downloads";
  const recent = byId("recent");
  const recover = byId("recover");
  recent.replaceChildren();
  recover.replaceChildren();
  for (const entry of response.actions || []) {
    const row = document.createElement("li");
    const name = document.createElement("span");
    name.textContent = name.title = entry.filename;
    const button = document.createElement("button");
    button.textContent = entry.kind === "resume" ? "Resume in browser" : "Retry import";
    button.setAttribute("aria-label", button.textContent + " " + entry.filename);
    button.addEventListener("click", async () => {
      button.disabled = true;
      showError("");
      const result = await send({ type: "recover-download", id: entry.id });
      if (!result?.ok) showError(result?.error || "Could not recover this transfer.");
      await loadActivity();
    });
    row.append(name, button);
    recover.append(row);
  }
  if (response.actions?.length) byId("activity").open = true;
  for (const entry of response.recent) {
    const row = document.createElement("li");
    const time = document.createElement("time");
    time.textContent = new Date(entry.time).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
    row.append(time, entry.text);
    recent.append(row);
  }
}

byId("browserMode").addEventListener("change", async () => {
  if (!siteHost) return;
  const box = byId("browserMode");
  box.disabled = true;
  showError("");
  try {
    const { browserSites } = await api.storage.local.get("browserSites");
    const sites = new Set(Array.isArray(browserSites) ? browserSites : []);
    if (box.checked) sites.add(siteHost);
    else sites.delete(siteHost);
    await api.storage.local.set({ browserSites: [...sites] });
  } catch {
    box.checked = !box.checked;
    showError("Could not save this site's download setting.");
  }
  box.disabled = false;
});

enabledBox.addEventListener("change", async () => {
  enabledBox.disabled = true;
  showError("");
  const response = await send({ type: "set-enabled", enabled: enabledBox.checked });
  if (!response?.ok) {
    enabledBox.checked = !enabledBox.checked;
    showError(response?.error || "Could not save the capture setting.");
  } else {
    await loadActivity();
  }
  enabledBox.disabled = false;
});

showMediaBox.addEventListener("change", async () => {
  showMediaBox.disabled = true;
  showError("");
  byId("media").hidden = !showMediaBox.checked;
  try {
    await api.storage.local.set({ showMedia: showMediaBox.checked });
    if (showMediaBox.checked) await loadSuggestions();
    else {
      scanVersion++;
      suggestions = [];
      scan = {};
      shown = PAGE_SIZE;
      render(latestItems);
    }
  } catch {
    showMediaBox.checked = !showMediaBox.checked;
    byId("media").hidden = !showMediaBox.checked;
    showError("Could not save the media list setting.");
  }
  showMediaBox.disabled = false;
});

api.runtime.onMessage.addListener((msg) => {
  if (msg?.type === "klippo-captures-changed") loadActivity();
  if (msg?.type === "klippo-popup-media" && msg.tabId === tabId) {
    receivedUpdate = true;
    render(msg.items);
  }
});

Promise.all([loadSettings(), loadMedia(), loadStatus(), loadActivity()]).then(loadSuggestions).catch(() => showError("Could not load the browser settings. Reopen Klippo to try again."));
