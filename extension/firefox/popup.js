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
  button.setAttribute("aria-label", action + " " + item.text);
  const feedback = row.node.querySelector(".error");
  feedback.textContent = error;
  feedback.hidden = !error;
}

function createRow(item) {
  const node = byId("stream").content.firstElementChild.cloneNode(true);
  const button = node.querySelector("button");
  const row = { item, node, button, sending: false, error: "" };
  button.addEventListener("click", async () => {
    row.sending = true;
    row.error = "";
    describeButton(row);
    if (row.item.hint) {
      const result = await send({ type: "check-page-video", tabId, key: row.item.key, page: row.item.page });
      row.sending = false;
      if (result?.ok && Array.isArray(result.items)) {
        suggestions = suggestions.filter(i => i.key !== row.item.key);
        render(result.items);
      } else {
        row.error = result?.error || "Play the video on the page to check it.";
        describeButton(row);
      }
      return;
    }
    const response = await send({ type: "download-media", tabId, key: row.item.key, videoOnly: row.item.videoOnly });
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
  const protectedVideo = items.some(item => item.encrypted);
  byId("record").disabled = protectedVideo;
  byId("canvas").hidden = byId("canvasHint").hidden = protectedVideo || tabId === null;
  byId("recordLabel").textContent = protectedVideo ? "Recording unavailable for protected video" : "Record a tab";
  const first = items[0];
  const seen = new Set(items.flatMap(i => [i.url, i.masterUrl, i.requestUrl]));
  items = items.concat(suggestions.filter(i => !seen.has(i.url)));
  const preset = sitePreference?.preset;
  const audioOnly = first?.audioOnly || first?.text?.startsWith("Audio only");
  quickKey = preset && first && !first.disabled && !first.videoOnly && (preset.quality === "Audio") === !!audioOnly ? first.key : null;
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
    row.item = item;
    const { node } = row;
    node.classList.toggle("audio", item.text.startsWith("Audio only"));
    node.querySelector("strong").textContent = item.text;
    const sub = node.querySelector(".sub");
    try {
      sub.textContent = new URL(item.url).hostname;
    } catch {
      sub.textContent = "";
    }
    sub.title = sub.textContent;
    const note = node.querySelector(".note");
    note.textContent = item.note || "";
    note.hidden = !item.note;
    describeButton(row);
    if (node !== list.children[index]) list.insertBefore(node, list.children[index] || null);
  });
  byId("count").textContent = String(items.length);
  list.hidden = items.length === 0;
  byId("empty").hidden = items.length > 0;
  // Moving an existing node with insertBefore can blur its button.
  if (focused && focused !== document.activeElement && list.contains(focused)) focused.focus({ preventScroll: true });
}

async function loadSuggestions() {
  if (tabId === null || !showMediaBox.checked) return;
  const response = await send({ type: "page-suggestions", tabId });
  suggestions = Array.isArray(response?.items) ? response.items.filter(i => i.hint) : [];
  render(latestItems);
}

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
  render(response.items || []);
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
    const url = api.runtime.getURL("recorder.html");
    // Return to a recorder already open in this window. Never forward the
    // page address or start sharing from the transient popup.
    const open = (await api.tabs.query({ currentWindow: true })).find(t => t.url === url);
    if (open) await api.tabs.update(open.id, { active: true });
    else await api.tabs.create({ url });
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
