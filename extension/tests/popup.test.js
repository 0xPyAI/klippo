"use strict";
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { EXTENSION } = require("./harness");

const script = fs.readFileSync(path.join(EXTENSION, "chromium", "popup.js"), "utf8");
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

async function popup({ url, visible = false, items = [], send = () => ({ ok: true }), save = async () => {} } = {}) {
  const doc = element();
  doc.getElementById = doc.querySelector;
  const el = (id) => doc.getElementById(id);
  el("stream").content = { firstElementChild: { cloneNode: element } };
  let listener;
  const browser = {
    tabs: { query: async () => [{ id: 42, url }] },
    storage: { local: { get: async () => ({ showMedia: visible }), set: save } },
    runtime: {
      onMessage: { addListener: (handler) => { listener = handler; } },
      async sendMessage(msg) {
        if (msg.type === "get-media") return { items };
        if (msg.type === "status") return { enabled: true, host: { ok: true } };
        return send(msg);
      },
    },
  };
  const window = { close() { this.closed = true; } };
  await vm.runInNewContext(script, { document: doc, window, browser, URL });
  return { el, window, update: (items, tabId = 42) => listener({ type: "klippo-popup-media", tabId, items }) };
}

test("TorUpload explains the browser transfer without showing the file address", async () => {
  const { el } = await popup({ url: "https://www.torupload.com/filedl/sample#fragment" });
  assert.match(el("captureHint").textContent, /after your browser finishes/);
  assert.doesNotMatch(el("captureHint").textContent, /sample|fragment/);
  for (const url of ["https://torupload.com.example.org/filedl/sample", "https://torupload.com:80@other.example/filedl/sample"]) {
    const other = await popup({ url });
    assert.equal(other.el("captureHint").textContent, undefined);
  }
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
