"use strict";
const test = require("node:test");
const assert = require("node:assert/strict");
const { loadBackground, plain, sleep } = require("./harness");
const m = require("./media");

/** Cookie stores: "0" for the normal windows, "1" for private windows. */
const cookieApi = {
  "cookies.getAllCookieStores": async () => [{ id: "0", incognito: false }, { id: "1", incognito: true }],
  "cookies.getAll": async (query) => (query.storeId === "1" ? [{ name: "who", value: "private" }] : [{ name: "who", value: "normal" }]),
};
const privateTab = { "tabs.get": async (id) => ({ id, incognito: true, url: "https://www.example.com/watch", title: "Private video" }) };

test("diagnostics identify Brave and report the extension version and capture switch with no tab data", async () => {
  const { bg, sentToHost } = withHost({
    "runtime.getManifest": () => ({ version: "1.9.3" }),
    "storage.local.get": async () => ({ enabled: false }),
  });
  bg.context.navigator.brave = { isBrave: async () => true };
  await bg.context.handleMessage({ type: "status" }, {});
  const diagnostic = sentToHost.find((message) => message.action === "ping");
  assert.deepEqual(plain(diagnostic), { action: "ping", browser_info: { name: "Brave", version: "1.9.3", capture: false, build: bg.get("EXTENSION_BUILD") } });
  assert.ok(diagnostic.browser_info.build > 0);
  delete bg.context.navigator.brave;
  for (const [ua, expected] of [["Firefox/130", "Firefox"], ["Chrome/131 Edg/131", "Edge"], ["OPR/95", "Opera"], ["Vivaldi/8", "Vivaldi"]]) {
    bg.context.navigator.userAgent = ua;
    assert.equal((await bg.context.connectionInfo()).name, expected);
  }
});

test("a missing private cookie store never falls back to the normal store", async () => {
  const { bg } = withHost({ "cookies.getAllCookieStores": async () => [{ id: "0" }] });
  assert.equal(await bg.context.cookieHeader("https://example.org", true), "");
});

test("preferred quality orders one video without hiding alternatives", () => {
  const { bg } = withHost();
  const variants = [{ quality: "2160p" }, { quality: "1080p" }, { quality: "720p" }, { audioOnly: true }];
  const preferred = bg.context.preferredFirst(variants, "FullHd");
  assert.equal(preferred[0].quality, "1080p");
  assert.equal(preferred.length, 4);
  assert.equal(bg.context.preferredFirst(variants, "Audio")[0].audioOnly, true);
  assert.equal(variants[0].quality, "2160p");
});

/** A background whose native host records each message and answers "ok". */
function withHost(api = {}) {
  const sentToHost = [];
  const bg = loadBackground({
    api: {
      ...cookieApi,
      ...api,
      "runtime.sendNativeMessage": async (_host, message) => {
        sentToHost.push(message);
        return { status: "ok" };
      },
    },
  });
  return { bg, sentToHost };
}

test("a video of a private window goes to Klippo with the private window's cookies", async () => {
  const { bg, sentToHost } = withHost(privateTab);
  const url = "https://cdn.example.com/v/clip.mp4";
  await bg.context.addMedia(5, { key: url, url, kind: "file", mime: "video/mp4", size: 5e6, referer: "", name: "", time: Date.now() });
  const answer = plain(await bg.context.downloadMedia(5, url, "https://www.example.com/watch"));
  assert.deepEqual(answer, { ok: true });
  const download = sentToHost.find((msg) => msg.action === "download");
  assert.equal(download.cookies, "who=private");
  assert.equal(download.private, true);
  assert.equal(download.media.title, "Private video");
  assert.equal(download.media.estimate, 5e6);
});

test("a video of a normal window goes with the normal cookies", async () => {
  const { bg, sentToHost } = withHost();
  const url = "https://cdn.example.com/v/clip.mp4";
  await bg.context.addMedia(5, { key: url, url, kind: "file", mime: "video/mp4", size: 5e6, referer: "", name: "", time: Date.now() });
  await bg.context.downloadMedia(5, url, "https://www.example.com/watch");
  assert.equal(sentToHost.find((msg) => msg.action === "download").cookies, "who=normal");
  assert.equal(sentToHost.find((msg) => msg.action === "download").private, false);
});

test("the playlist of a private window is read without cookies", async () => {
  const MASTER = "https://cdn.example.com/hls/master.m3u8";
  const net = m.server({ [MASTER]: Buffer.from("#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=800000,RESOLUTION=640x360\nlow.m3u8\n") });
  const bg = loadBackground({ fetch: net.fetch, api: privateTab });
  await bg.context.addMedia(5, { key: MASTER, url: MASTER, kind: "hls", mime: "application/vnd.apple.mpegurl", size: null, referer: "", name: "", time: Date.now() });
  for (let i = 0; i < 50 && !net.requests.length; i++) await sleep(10);
  assert.equal(net.requests[0].init.credentials, "omit");
});

test("the panel gets Klippo's settings also while the first read is on its way", async () => {
  let reads = 0;
  const bg = loadBackground({
    api: {
      "runtime.sendNativeMessage": async (_host, message) => {
        if (message.action !== "config") return { status: "ok" };
        reads++;
        await sleep(100); // Klippo starts and answers
        return { status: "ok", panel: { mini: true, types: ["mp4"] } };
      },
    },
  });
  // background.js reads the settings when it starts; content.js asks at once.
  const listener = bg.listeners["runtime.onMessage"][0];
  const answer = await new Promise((resolve) => listener({ type: "get-panel-config" }, { tab: { id: 1 } }, resolve));
  assert.deepEqual(plain(answer), { panel: { mini: true, types: ["mp4"] }, magnet: false });
  assert.equal(reads, 1, "one read for both");
});
