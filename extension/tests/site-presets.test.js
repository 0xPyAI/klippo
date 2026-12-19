"use strict";
const test = require("node:test");
const assert = require("node:assert/strict");
const { loadBackground, plain } = require("./harness");

const site = "video.example";
const preset = { quality: "Hd", format: "Webm", languages: "ta, en" };

function setup() {
  const tab = { id: 7, url: "https://www.video.example/watch?private=123#chapter" };
  const edits = [];
  const state = { saved: preset };
  const bg = loadBackground({ api: {
    "tabs.get": async () => tab,
    "runtime.getManifest": () => ({ version: "1.9.3" }),
    "runtime.sendNativeMessage": async (_, request) => {
      if (request.action === "config") return {
        status: "ok", video_quality: "Best", extension_build: 2, audio_languages: ["fr"],
        site_presets: state.saved ? { [site]: state.saved } : {},
      };
      if (request.action === "site-preset") {
        edits.push(plain(request));
        state.saved = request.site_edit.preset;
      }
      return { status: "ok" };
    },
  } });
  const send = (type, data, sender = {}) => bg.context.handleMessage({ type, tabId: tab.id, ...data }, sender);
  return { tab, edits, bg, send };
}

test("the popup applies a host preset only to the current page and keeps every quality selectable", async () => {
  const { tab, bg, send } = setup();
  const aac = { itag: 140, mime: 'audio/mp4; codecs="mp4a.40.2"', audioDefault: true, size: 10 };
  const english = { itag: 251, mime: 'audio/webm; codecs="opus"', audioTrackId: "en.1", audioDefault: true, size: 10 };
  const tamil = { ...english, audioTrackId: "ta.1", audioDefault: false, size: 20 };
  const hd = { itag: 136, mime: 'video/mp4; codecs="avc1.640028"', height: 720, size: 200 };
  const vp9 = { ...hd, itag: 247, mime: 'video/webm; codecs="vp9"' };
  const full = { ...hd, itag: 137, height: 1080, size: 400 };
  const info = { videoId: "sample", formats: [aac, english, tamil, hd, vp9, full] };
  bg.get("youtube").set(tab.id, { info, templates: [{ url: "https://files.example", body: "AA==" }] });
  const response = plain(await send("get-media"));
  assert.deepEqual(response.site, { host: site, preset, quality: "Best" });
  assert.deepEqual(response.items.map(item => item.key), ["yt:sample:247", "yt:sample:137", "yt:sample:audio"]);
  assert.equal(response.items[0].size, 220);
  assert.equal(response.items[0].type, "webm");
  tab.url = "https://other.video.example/watch";
  const other = await send("get-media");
  assert.equal(other.site.preset, null);
  assert.equal(other.items[0].key, "yt:sample:137");
  assert.deepEqual(plain(bg.context.audioLanguages(tab.id)), ["fr"]);
});

test("site edits use only the current hostname, survive a config reload, and reset to the global defaults", async () => {
  const { tab, bg, edits, send } = setup();
  await bg.context.loadAudioPreferences(tab.id);
  assert.deepEqual(plain(bg.context.audioLanguages(tab.id)), ["ta", "en"]);
  const updated = { ...preset, quality: "Audio", format: "Any", languages: "de" };
  assert.equal((await send("save-preset", { host: site, preset: updated })).ok, true);
  assert.deepEqual(edits[0], { action: "site-preset", site_edit: { host: site, preset: updated } });
  assert.deepEqual(plain((await send("get-media")).site.preset), updated);
  assert.deepEqual(plain(bg.context.audioLanguages(tab.id)), ["de"]);
  assert.equal((await send("save-preset", { host: site, preset: null })).ok, true);
  assert.equal((await send("get-media")).site.preset, null);
  assert.deepEqual(plain(bg.context.audioLanguages(tab.id)), ["fr"]);
  bg.listeners["tabs.onRemoved"][0](tab.id);
  assert.equal(bg.get("tabUrls").has(tab.id), false);
});

test("page scripts, private tabs, restricted tabs and a changed tab cannot write a site preference", async () => {
  const { tab, send, edits } = setup();
  await send("get-media");
  const change = { host: site, preset };
  assert.equal((await send("get-media", {}, { tab })).site, undefined);
  assert.equal((await send("save-preset", change, { tab })).ok, false);
  tab.incognito = true;
  assert.equal((await send("get-media")).site, undefined);
  assert.equal((await send("save-preset", change)).ok, false);
  tab.incognito = false;
  for (const url of ["about:blank", "https://different.example", "https://other.example@video.example/"]) {
    tab.url = url;
    assert.equal((await send("save-preset", change)).ok, false);
  }
  assert.deepEqual(edits, []);
});

test("failed media sends can immediately retry and concurrent clicks share the actual result", async () => {
  const bg = loadBackground();
  let attempts = 0;
  bg.context.sendMedia = async () => ({ ok: ++attempts > 1 });
  const click = () => bg.context.downloadMedia(8, "movie");
  const results = await Promise.all([click(), click()]);
  assert.deepEqual(results.map(r => r.ok), [false, false]);
  assert.equal((await click()).ok, true);
  assert.equal((await click()).ok, true);
  assert.equal(attempts, 2);
});
