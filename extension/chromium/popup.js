// Toolbar popup. Keep a row's focus and download feedback across live stream updates.
const api = globalThis.browser ?? globalThis.chrome;
const byId = (id) => document.getElementById(id);
const enabledBox = byId("enabled");
const showMediaBox = byId("showMedia");
const hostLabel = byId("host");
const list = byId("list");
const rows = new Map();
let tabId = null;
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
  const action = sending ? "Sending…" : item.disabled ? "Unavailable" : error ? "Retry" : "Download";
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
    const response = await send({ type: "download-media", tabId, key: row.item.key });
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
    sub.title = item.url;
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

async function loadMedia() {
  const [tab] = await api.tabs.query({ active: true, currentWindow: true });
  tabId = tab?.id ?? null;
  try {
    const url = new URL(tab?.url);
    if (/^https?:$/.test(url.protocol) && /(^|\.)torupload\.com\.?$/i.test(url.hostname)) {
      byId("captureHint").textContent = "TorUpload files appear in Klippo after your browser finishes saving them.";
    }
  } catch {} // The browser can omit the address for a restricted tab.
  const media = await send({ type: "get-media", tabId });
  // New media can arrive while the initial request is in flight.
  if (!receivedUpdate) render(media?.items || []);
}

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
}

enabledBox.addEventListener("change", async () => {
  enabledBox.disabled = true;
  showError("");
  const response = await send({ type: "set-enabled", enabled: enabledBox.checked });
  if (!response?.ok) {
    enabledBox.checked = !enabledBox.checked;
    showError(response?.error || "Could not save the capture setting.");
  }
  enabledBox.disabled = false;
});

showMediaBox.addEventListener("change", async () => {
  showMediaBox.disabled = true;
  showError("");
  byId("media").hidden = !showMediaBox.checked;
  try {
    await api.storage.local.set({ showMedia: showMediaBox.checked });
  } catch {
    showMediaBox.checked = !showMediaBox.checked;
    byId("media").hidden = !showMediaBox.checked;
    showError("Could not save the media list setting.");
  }
  showMediaBox.disabled = false;
});

api.runtime.onMessage.addListener((msg) => {
  if (msg?.type === "klippo-popup-media" && msg.tabId === tabId) {
    receivedUpdate = true;
    render(msg.items);
  }
});

Promise.all([loadSettings(), loadMedia(), loadStatus()]).catch(() => showError("Could not load the browser settings. Reopen Klippo to try again."));
