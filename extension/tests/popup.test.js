"use strict";
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { EXTENSION } = require("./harness");

const directory = process.env.KLIPPO_BACKGROUND ? path.dirname(process.env.KLIPPO_BACKGROUND) : path.join(EXTENSION, "chromium");
const script = fs.readFileSync(path.join(directory, "popup.js"), "utf8");
const movie = { key: "hd", text: "1080p · MP4", url: "https://media.example.org/movie.mp4?token=private" };
const sound = { key: "audio", text: "Audio only · M4A", url: "https://media.example.org/audio.m4a" };

// Only the parts of the popup template and extension API used by the event handlers.
function element() {
  const parts = new Map();
  return {
    children: [],
    classList: { toggle() {} },
    addEventListener(type, handler) { this[type] = handler; },
    setAttribute(key, value) { this[key] = value; },
    append(...items) { this.children.push(...items); },
    replaceChildren(...items) { this.children = items; },
    querySelector(selector) {
      if (!parts.has(selector)) parts.set(selector, element());
      return parts.get(selector);
    },
    insertBefore(child, next) {
      child.remove?.();
      this.children.splice(next ? this.children.indexOf(next) : this.children.length, 0, child);
      child.remove = () => this.children.splice(this.children.indexOf(child), 1);
    },
  };
}

async function popup({ url, incognito = false, site, visible = false, items = [], suggestions = [], diagnostics, send = () => ({ ok: true }), save = async () => {}, activity = { recent: [] }, build = 2, bundled = 2 } = {}) {
  const doc = element();
  doc.getElementById = doc.querySelector;
  doc.createElement = element;
  const el = (id) => doc.getElementById(id);
  el("stream").content = { firstElementChild: { cloneNode: element } };
  let listener;
  const opened = [];
  const browser = {
    tabs: { query: async () => [{ id: 42, url, incognito }],
      sendMessage: async (id, message) => send({ ...message, id }),
      create: async options => opened.push(options), update: async (id, options) => opened.push({ id, ...options }) },
    storage: { local: { get: async () => ({ showMedia: visible }), set: save } },
    runtime: {
      getURL: file => "chrome-extension://klippo/" + file,
      onMessage: { addListener: (handler) => { listener = handler; } },
      async sendMessage(msg) {
        if (msg.type === "get-media") return { items, site };
        if (msg.type === "page-suggestions") return { items: suggestions, diagnostics };
        if (msg.type === "status") return { enabled: true, build, host: { ok: true, build: bundled } };
        if (msg.type === "capture-diagnostics") return activity;
        return send(msg);
      },
    },
  };
  const window = { close() { this.closed = true; }, addEventListener(type, fn) { this[type] = fn; },
    setInterval(fn, ms) { this.tick = fn; this.interval = ms; return 1; }, clearInterval() { this.tick = undefined; } };
  await vm.runInNewContext(script, { document: doc, window, browser, URL });
  return { el, window, opened, update: (items, tabId = 42) => listener({ type: "klippo-popup-media", tabId, items }) };
}

test("Flaticon explains browser capture without exposing a private icon link", async () => {
  const { el } = await popup({ url: "https://www.flaticon.com/free-icon/camera_654321?origin=search" });
  assert.match(el("captureHint").textContent, /Flaticon.*browser/);
  assert.doesNotMatch(el("captureHint").textContent, /camera|654321|search/);
  const other = await popup({ url: "https://flaticon.com.example.org/free-icon/camera_654321" });
  assert.equal(other.el("captureHint").textContent, undefined);
});

test("TorUpload explains the browser transfer without showing the file address", async () => {
  const { el } = await popup({ url: "https://www.torupload.com/filedl/sample#fragment" });
  assert.match(el("captureHint").textContent, /after your browser finishes/);
  assert.doesNotMatch(el("captureHint").textContent, /sample|fragment/);
  for (const url of ["https://torupload.com.example.org/filedl/sample", "https://torupload.com:80@other.example/filedl/sample"]) {
    const other = await popup({ url });
    assert.equal(other.el("captureHint").textContent, undefined);
  }
});

test("the popup identifies an older build in either direction and retries the selected import", async () => {
  const activity = { recent: [{ time: Date.now(), text: "The browser kept this file." }], actions: [{ id: 5, kind: "import", filename: "movie.zip" }] };
  const seen = [];
  const { el } = await popup({ build: 1, activity, send: msg => {
    seen.push([msg.type, msg.id]);
    activity.actions.length = 0;
    return { ok: true };
  }});
  assert.equal(el("update").hidden, false);
  assert.match(el("update").textContent, /newer extension/);
  assert.equal(el("latest").textContent, activity.recent[0].text);
  assert.equal(el("activity").open, true);
  const button = el("recover").children[0].children[1];
  assert.equal(button.textContent, "Retry import");
  await button.click();
  assert.deepEqual(seen, [["recover-download", 5]]);
  assert.equal(el("recover").children.length, 0);
  assert.match((await popup({ bundled: 0 })).el("update").textContent, /Update Klippo/);
  assert.equal((await popup()).el("update").hidden, true);
  const newer = (await popup({ build: 3, bundled: 2 })).el("update");
  assert.match(newer.textContent, /extension is newer/);
  assert.doesNotMatch(newer.textContent, /Update Klippo for live progress/);
});

test("switching off capture clears the popup's stale recovery buttons", async () => {
  const activity = { recent: [], actions: [{ id: 5, kind: "resume", filename: "report.zip" }] };
  const { el } = await popup({ activity, send: msg => {
    assert.equal(msg.type, "set-enabled");
    assert.equal(msg.enabled, false);
    activity.actions = [];
    return { ok: true };
  }});
  assert.equal(el("recover").children.length, 1);
  el("enabled").checked = false;
  await el("enabled").change();
  assert.equal(el("recover").children.length, 0);
  assert.equal(el("enabled").disabled, false);
});

test("the media list starts hidden, follows the current tab and never renders signed links as labels", async () => {
  let saved;
  const { el, update } = await popup({ save: async (v) => { saved = v.showMedia; } });
  assert.equal(el("media").hidden, true);
  el("showMedia").checked = true;
  await el("showMedia").change();
  assert.equal(saved, true);
  assert.equal(el("media").hidden, false);
  assert.equal(el("empty").hidden, false);
  update([movie], 999);
  assert.equal(el("count").textContent, "0");
  update([movie, { ...sound, disabled: true, note: "Unavailable" }]);
  assert.equal(el("count").textContent, "2");
  const [first, second] = el("list").children;
  assert.equal(first.querySelector(".sub").textContent, "media.example.org");
  assert.equal(second.querySelector("button").disabled, true);
  assert.equal(second.querySelector(".note").textContent, "Unavailable");
  update([]);
  assert.equal(el("list").children.length, 0);
  assert.equal(el("empty").hidden, false);
});

test("a live update preserves an in-flight download and the same button can retry an error", async () => {
  let finish;
  const sent = [];
  const { el, update, window } = await popup({
    visible: true, items: [movie],
    send(msg) {
      sent.push([msg.tabId, msg.key]);
      return sent.length > 1 ? { ok: true } : new Promise((resolve) => { finish = resolve; });
    },
  });
  const row = el("list").children[0];
  const button = row.querySelector("button");
  const pending = button.click();
  update([sound, movie]);
  assert.equal(el("list").children[1], row);
  assert.equal(button.disabled, true);
  finish({ ok: false, error: "Offline" });
  await pending;
  assert.equal(button.disabled, false);
  assert.equal(row.querySelector(".error").textContent, "Offline");
  assert.equal(button.querySelector("span").textContent, "Retry");
  await button.click();
  assert.deepEqual(sent, [[42, "hd"], [42, "hd"]]);
  assert.equal(window.closed, true);
});

test("failed switch changes restore the saved setting", async () => {
  const { el } = await popup({ send: () => ({ ok: false }), save: async () => { throw Error("Storage unavailable"); } });
  for (const id of ["enabled", "showMedia"]) {
    const control = el(id);
    const initial = control.checked;
    control.checked = !initial;
    await control.change();
    assert.equal(control.checked, initial);
    assert.equal(control.disabled, false);
    assert.equal(el("error").hidden, false);
  }
  assert.equal(el("media").hidden, true);
});

test("the browser preference stores only the active hostname and is unavailable on private tabs", async () => {
  const url = "https://www.media.example.org/films?temporary=123#chapter";
  const saved = [];
  const { el } = await popup({ url, save: v => saved.push(...v.browserSites) });
  el("browserMode").checked = true;
  await el("browserMode").change();
  assert.deepEqual(saved, ["www.media.example.org"]);
  assert.notEqual((await popup({ url, incognito: true })).el("browserSiteRow").hidden, false);
});

test("saving and resetting a site preset updates the one-click choice while the media list is hidden", async () => {
  const site = { host: "media.example.org", quality: "FullHd", preset: null };
  const received = [];
  const { el, update, window } = await popup({ site, items: [movie, sound], send(msg) {
    received.push(JSON.parse(JSON.stringify(msg)));
    return { ok: true, items: [sound, movie] };
  } });
  assert.equal(el("quality").value, "FullHd");
  assert.equal(el("quick").hidden, true);
  el("quality").value = "Audio";
  el("container").value = "Mp4";
  el("languages").value = " ta, en ";
  await el("savePreset").click();
  assert.deepEqual(received[0], { type: "save-preset", tabId: 42, host: site.host, preset: { quality: "Audio", format: "Mp4", languages: "ta, en" } });
  assert.equal(el("quick").hidden, false);
  assert.match(el("quickLabel").textContent, /Audio only/);
  update([movie]);
  assert.equal(el("quick").hidden, true);
  update([{ ...sound, disabled: true }]);
  assert.equal(el("quick").hidden, true);
  update([sound, movie]);
  await el("quick").click();
  assert.deepEqual(received[1], { type: "download-media", tabId: 42, key: "audio" });
  assert.equal(window.closed, true);
  await el("resetPreset").click();
  assert.equal(received[2].preset, null);
  assert.equal(el("resetPreset").disabled, true);
  assert.equal(el("quick").hidden, true);
});

test("a failed preset write leaves the previous choice active", async () => {
  const site = { host: "media.example.org", preset: { quality: "Hd", format: "Webm", languages: "ta" } };
  const { el } = await popup({ site, items: [movie], send: () => ({ ok: false, error: "Settings are open" }) });
  assert.equal(el("languages").value, "ta");
  await el("resetPreset").click();
  assert.equal(el("error").textContent, "Settings are open");
  assert.equal(el("resetPreset").disabled, false);
  assert.equal(el("quick").hidden, false);
});

test("an Instagram preset offers one-click video only after sound is matched", async () => {
  const site = { host: "instagram.com", preset: { quality: "Best", format: "Any", languages: "" } };
  const sent = [];
  const only = { ...movie, videoOnly: true, text: "720p · video only · audio not matched", note: "Play with sound." };
  const { el, update } = await popup({ site, items: [only], send: msg => { sent.push(msg); return { ok: true }; } });
  assert.equal(el("quick").hidden, true);
  assert.equal(el("list").children[0].querySelector(".note").textContent, only.note);
  update([{ ...movie, text: "720p · MP4 · with audio" }, sound]);
  assert.equal(el("quick").hidden, false);
  assert.match(el("quickLabel").textContent, /with audio/);
  update([only]);
  assert.equal(el("quick").hidden, true);
  await el("list").children[0].querySelector("button").click();
  assert.equal(sent[0].videoOnly, true);
});

test("From page suggestions require a check and never become one-click downloads", async () => {
  const hint = { hint: true, text: "MP4 · From page", key: "page:" + movie.url, url: movie.url, page: "https://example.org/" };
  const calls = [];
  const { el, window } = await popup({
    visible: true, suggestions: [hint], site: { host: "example.org", preset: { quality: "Best" } },
    send(msg) { calls.push(msg.type); return { ok: true, items: [movie] }; },
  });
  const button = () => el("list").children[0].querySelector("button");
  assert.equal(el("quick").hidden, true);
  assert.equal(button().querySelector("span").textContent, "Check");
  assert.equal(el("list").children[0].querySelector(".sub").textContent, "media.example.org");
  assert.deepEqual(calls, []);
  await button().click();
  assert.equal(button().querySelector("span").textContent, "Download");
  assert.equal(window.closed, undefined);
  await button().click();
  assert.equal(window.closed, true);
  assert.deepEqual(calls, ["check-page-video", "download-media"]);
});

test("a missed metadata check can be retried and a real stream replaces its hint", async () => {
  const hint = { hint: true, text: "HLS · From page", url: movie.url, key: "page:" + movie.url };
  const { el, update } = await popup({ visible: true, suggestions: [hint], send: () => ({ ok: false, error: "Play it first" }) });
  const row = el("list").children[0];
  await row.querySelector("button").click();
  assert.equal(row.querySelector(".error").textContent, "Play it first");
  assert.equal(row.querySelector("button").querySelector("span").textContent, "Retry");
  update([{ ...movie, url: sound.url, masterUrl: movie.url }]);
  assert.equal(el("list").children.length, 1);
  assert.equal(el("list").children[0].querySelector("strong").textContent, movie.text);
});

test("recording opens a visible local page without the source URL or reuses the recorder tab", async () => {
  const url = "chrome-extension://klippo/recorder.html";
  const ui = await popup({ url: "https://example.org/watch?secret=private" });
  assert.deepEqual(ui.opened, []);
  await ui.el("record").click();
  assert.deepEqual(ui.opened.map(x => ({ ...x })), [{ url: url + "?tab=42" }]);
  assert.equal(ui.window.closed, true);
  const targets = [];
  const existing = await popup({ url, send(msg) {
    if (msg.type === "klippo-recorder-target") targets.push({ ...msg });
    return { ok: true };
  } });
  await existing.el("record").click();
  assert.deepEqual(existing.opened, [{ id: 42, active: true }]);
  assert.deepEqual(targets, [{ type: "klippo-recorder-target", tabId: 42 }]);
  // Protected playback can be recorded with capture assist.
  const protectedTab = await popup({ items: [{ ...movie, disabled: true, encrypted: true }] });
  assert.equal(protectedTab.el("record").disabled, false);
  await protectedTab.el("record").click();
  assert.deepEqual(protectedTab.opened.map(x => ({ ...x })), [{ url: url + "?tab=42" }]);
  assert.match(protectedTab.el("emptyHelp").textContent, /DRM capture assist/);
});

test("the canvas picker targets the current tab only after a trusted click and hides for protected video", async () => {
  const sent = [];
  const { el, window, update } = await popup({ url: movie.url, send(msg) { sent.push(msg); return { ok: true }; } });
  const canvas = el("canvas");
  assert.equal(canvas.hidden, false);
  await canvas.click({ isTrusted: false });
  assert.equal(sent.length, 0);
  update([{ ...movie, encrypted: true }]);
  assert.equal(canvas.hidden, true);
  assert.equal(el("canvasHint").hidden, true);
  await canvas.click({ isTrusted: true });
  assert.equal(sent.length, 0);
  update([movie]);
  await canvas.click({ isTrusted: true });
  assert.deepEqual(sent, [{ type: "klippo-select-canvas", id: 42 }]);
  assert.equal(window.closed, true);
});

test("Show more keeps focusable rows, refreshes metadata locally and stops scanning when hidden", async () => {
  const suggestions = Array.from({ length: 12 }, (_, i) => ({ hint: true, key: "hint-" + i, url: "https://cdn.example.org/lesson" + i + ".mp4",
    title: "Lesson " + i, text: "1080p · MP4 · From page", preview: i ? "https://tracking.example.org/" : "data:image/jpeg;base64,/9j/AA==" }));
  const ui = await popup({ visible: true, suggestions, diagnostics: { players: 2, frames: 2 },
    send: () => assert.fail("a scan must never start a download") });
  const { el, window } = ui;
  assert.equal(el("list").children.length, 8);
  assert.equal(el("count").textContent, "12");
  assert.match(el("scanCount").textContent, /2 players.*12 suggestions/);
  assert.match(el("scanHelp").textContent, /embedded frame/);
  assert.equal(el("list").children[0].querySelector(".preview").hidden, false);
  assert.equal(el("list").children[1].querySelector(".preview").src, undefined);
  el("more").click();
  assert.equal(el("list").children.length, 12);
  assert.equal(el("list").children[11].querySelector(".title").textContent, "Lesson 11");
  assert.equal(el("more").hidden, true);
  const first = el("list").children[0];
  suggestions.splice(1);
  await window.tick();
  assert.equal(el("list").children.length, 1);
  assert.equal(el("list").children[0], first);
  suggestions.length = 0;
  await el("refresh").click();
  assert.equal(el("list").children.length, 0);
  assert.match(el("emptyHelp").textContent, /Play the video/);
  el("showMedia").checked = false;
  await el("showMedia").change();
  suggestions.push({ hint: true, key: "test", text: "MP4" });
  await window.tick();
  assert.equal(el("count").textContent, "0");
  window.pagehide();
  assert.equal(window.tick, undefined);
});

test("diagnostics distinguish protection, unsupported pages, streams and site exclusions", async () => {
  for (const [diagnostics, text] of [[{ protected: 1 }, /protected/i], [{ connected: false }, /site access/],
    [{ excluded: true }, /excluded/], [{ restricted: true }, /unavailable/], [{ blob: 1 }, /temporary media/],
    [{ pending: 1 }, /checking/], [{ live: 1 }, /live media/], [{ waiting: 1 }, /Press play/]]) {
    const { el } = await popup({ visible: true, diagnostics });
    assert.match(el("emptyHelp").textContent, text);
    if (diagnostics.protected) {
      assert.equal(el("record").disabled, false);
      assert.equal(el("canvas").hidden, true);
    }
  }
});

test("soundtrack selection survives live updates and changes the displayed estimate and request", async () => {
  const entry = { ...movie, tracks: [
    { id: "en", label: "English", text: "720p · ~2 MB", selected: true },
    { id: "ta", label: "Tamil", text: "720p · ~3 MB" },
  ] };
  const messages = [];
  const { el, update } = await popup({ items: [entry], visible: true, send(msg) { messages.push(msg); return { ok: true }; } });
  const node = el("list").children[0], select = node.querySelector(".track");
  assert.equal(select.value, "en");
  select.value = "ta";
  select.change();
  update([{ ...entry }]);
  assert.equal(select.value, "ta");
  assert.equal(node.querySelector("strong").textContent, "720p · ~3 MB");
  assert.deepEqual(messages, []);
  await node.querySelector("button").click();
  assert.equal(messages[0].audioId, "ta");
});

test("an unchecked inline soundtrack always requires Check before Download", async () => {
  const calls = [];
  const hint = { hint: true, text: "Video + audio", url: movie.url, key: "h", page: "https://example.org/",
    tracks: [{ label: "English", id: "inline-0", selected: true }, { label: "Tamil", id: "inline-1" }] };
  const { el } = await popup({ visible: true, suggestions: [hint], send(msg) {
    calls.push([msg.type, msg.audioId]); return { ok: true, items: [movie] };
  } });
  const row = () => el("list").children[0];
  const set = id => { const select = row().querySelector(".track"); select.value = id; select.change(); };
  set("inline-1");
  await row().querySelector("button").click();
  assert.equal(row().querySelector(".track").value, "inline-1");
  set("inline-0");
  assert.equal(row().querySelector("button").querySelector("span").textContent, "Check");
  await row().querySelector("button").click();
  await row().querySelector("button").click();
  assert.deepEqual(calls, [["check-page-video", "inline-1"], ["check-page-video", "inline-0"], ["download-media", undefined]]);
});
