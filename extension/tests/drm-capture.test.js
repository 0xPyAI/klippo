"use strict";
const test = require("node:test");
const assert = require("node:assert/strict");
const { panel, player, Video, item, master } = require("./panel");
const { loadBackground, plain } = require("./harness");

test("capture assist sets an invisible filter on protected videos and restores earlier styles", async () => {
  const p = player();
  p.video.style.setProperty("filter", "contrast(1.1)", "important");
  const idle = Object.assign(new Video({}), { currentSrc: "blob:https://lessons.example.org/idle" });
  const ui = await panel({ players: [p], videos: [p.video, idle], items: [item(master)] });
  const replies = [];
  // Nothing is protected yet.
  ui.receive({ type: "klippo-drm-assist", on: true }, {}, reply => replies.push(reply));
  assert.equal(p.video.style.getPropertyValue("filter"), "contrast(1.1)");
  assert.equal(replies.at(-1).applied, 0);

  p.video.mediaKeys = {};
  ui.receive({ type: "klippo-drm-assist", on: true }, {}, reply => replies.push(reply));
  assert.equal(p.video.style.getPropertyValue("filter"), "blur(0px)");
  assert.equal(p.video.style.getPropertyPriority("filter"), "important");
  assert.equal(p.video.style.getPropertyValue("backdrop-filter"), "blur(0px)");
  assert.equal(p.video.style.getPropertyPriority("backdrop-filter"), "important");
  assert.equal(p.video.style.getPropertyValue("transform"), "translateZ(0)");
  assert.equal(p.video.style.getPropertyPriority("transform"), "important");
  assert.equal(replies.at(-1).applied, 1);
  assert.equal(idle.style.getPropertyValue("filter"), "");
  assert.equal(idle.style.getPropertyValue("backdrop-filter"), "");
  assert.equal(idle.style.getPropertyValue("transform"), "");

  ui.receive({ type: "klippo-drm-assist", on: false }, {}, reply => replies.push(reply));
  assert.equal(p.video.style.getPropertyValue("filter"), "contrast(1.1)");
  assert.equal(p.video.style.getPropertyPriority("filter"), "important");
  assert.equal(p.video.style.getPropertyValue("backdrop-filter"), "");
  assert.equal(p.video.style.getPropertyValue("transform"), "");
  assert.equal(replies.at(-1).applied, 0);
});

test("capture assist follows newly protected players and releases on page exit", async () => {
  const p = player();
  const ui = await panel({ players: [p], videos: [p.video], items: [item(master)] });
  ui.receive({ type: "klippo-drm-assist", on: true }, {}, () => {});
  assert.equal(p.video.style.getPropertyValue("filter"), "");
  // A player that starts protected playback later receives the assist.
  ui.document.fire("encrypted", p.video);
  assert.equal(p.video.style.getPropertyValue("filter"), "blur(0px)");
  assert.equal(p.video.style.getPropertyPriority("filter"), "important");
  // The tab recorder also signs off when sharing stops.
  ui.receive({ type: "klippo-drm-assist", on: true }, {}, () => {});
  ui.receive({ type: "klippo-drm-assist", on: false }, {}, () => {});
  assert.equal(p.video.style.getPropertyValue("filter"), "");

  ui.receive({ type: "klippo-drm-assist", on: true }, {}, () => {});
  assert.equal(p.video.style.getPropertyValue("filter"), "blur(0px)");
  ui.window.fire("pagehide");
  assert.equal(p.video.style.getPropertyValue("filter"), "");
});

test("capture assist keeps a filter after a new protected player appears while active", async () => {
  const p = player();
  const ui = await panel({ players: [p], videos: [p.video], items: [item(master)] });
  ui.receive({ type: "klippo-drm-assist", on: true }, {}, () => {});
  const late = Object.assign(new Video({}), { mediaKeys: {} });
  ui.mount(late);
  ui.receive({ type: "klippo-drm-assist", on: true }, {}, () => {});
  assert.equal(late.style.getPropertyValue("filter"), "blur(0px)");
  ui.receive({ type: "klippo-drm-assist", on: false }, {}, () => {});
  assert.equal(late.style.getPropertyValue("filter"), "");
});

test("background forwards capture assist only from extension pages to a tab", async () => {
  const sent = [];
  const bg = loadBackground({ api: { "tabs.sendMessage": async (id, msg) => {
    sent.push([id, msg]);
    return { ok: true };
  } } });
  const fromPage = await bg.context.handleMessage({ type: "klippo-drm-assist", tabId: 5, on: true },
    { tab: { id: 9, url: "https://example.org/" }, url: "https://example.org/" });
  assert.equal(fromPage.ok, false);
  assert.equal(sent.length, 0);
  for (const bad of [{ tabId: 0, on: true }, { tabId: "5", on: true }, { tabId: 5, on: "yes" }, { tabId: 5 }]) {
    const reply = await bg.context.handleMessage({ type: "klippo-drm-assist", ...bad }, {});
    assert.equal(reply.ok, false, JSON.stringify(bad));
  }
  assert.equal(sent.length, 0);
  const ok = await bg.context.handleMessage({ type: "klippo-drm-assist", tabId: 5, on: true },
    { url: "chrome-extension://klippo/recorder.html" });
  assert.equal(ok.ok, true);
  assert.deepEqual(plain(sent), [[5, { type: "klippo-drm-assist", on: true }]]);
  const failed = loadBackground({ api: { "tabs.sendMessage": async () => { throw Error("no receiver"); } } });
  const none = await failed.context.handleMessage({ type: "klippo-drm-assist", tabId: 5, on: false }, {});
  assert.equal(none.ok, false);
  assert.equal((await bg.context.handleMessage({ type: "klippo-recorder-target", tabId: 5 }, {})).ok, true);
});
