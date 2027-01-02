"use strict";
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { EXTENSION, loadBackground, plain } = require("./harness");

test("DASH and HLS DRM metadata keep the key system, PSSH, scheme and license URL", () => {
  const bg = loadBackground();
  const dash = bg.context.drmFromDash(
    '<MPD><ContentProtection schemeIdUri="urn:mpeg:dash:mp4protection:2011" value="cbcs"/>' +
    '<ContentProtection schemeIdUri="urn:uuid:EDEF8BA9-79D6-4ACE-A3C8-27DCD51D21ED"><cenc:pssh>QUJDRA==</cenc:pssh></ContentProtection>' +
    '<ContentProtection schemeIdUri="urn:uuid:xxxx"><dashif:Laurl>https://license.example/wv?x=1&amp;y=2</dashif:Laurl></ContentProtection></MPD>');
  assert.deepEqual(plain(dash), { system: "widevine", scheme: "cbcs", pssh: ["QUJDRA=="], license_url: "https://license.example/wv?x=1&y=2" });
  const hls = bg.context.drmFromHls('#EXTM3U\n#EXT-X-KEY:METHOD=SAMPLE-AES,URI="data:text/plain;base64,QUJDRA==",KEYFORMAT="urn:uuid:edef8ba9-79d6-4ace-a3c8-27dcd51d21ed"\n#EXTINF:4,\na.ts');
  assert.deepEqual(plain(hls), { system: "widevine", scheme: "cbcs", pssh: ["QUJDRA=="], license_url: "" });
  assert.equal(bg.context.drmFromHls("#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,URI=\"key.bin\"\n"), null);
});

test("page EME hints merge into item DRM metadata and reject unsafe license addresses", async () => {
  const bg = loadBackground();
  const tab = { id: 7, url: "https://example.org/watch" };
  await bg.context.handleMessage({ type: "drm-info", keySystem: "com.widevine.alpha", pssh: "QUJDRA==" }, { tab, frameId: 0 });
  await bg.context.handleMessage({ type: "drm-info", licenseUrl: "https://license.example/wv", headers: { Authorization: "Bearer token", Host: "ignored.example" } }, { tab, frameId: 0 });
  await bg.context.handleMessage({ type: "drm-info", licenseUrl: "javascript:alert(1)", pssh: "not base64!" }, { tab, frameId: 0 });
  assert.equal((await bg.context.handleMessage({ type: "drm-info", licenseUrl: "https://license.example/x" }, {})).ok, false);
  const item = { encrypted: true, kind: "dash", drm: { system: "", scheme: "cenc", pssh: ["Rk9P"], license_url: "" } };
  const drm = plain(bg.context.drmForItem(item, 7));
  assert.equal(drm.system, "widevine");
  assert.equal(drm.scheme, "cenc");
  assert.deepEqual(drm.pssh, ["Rk9P", "QUJDRA=="]);
  assert.equal(drm.license_url, "https://license.example/wv");
  assert.deepEqual(drm.license_headers, { Authorization: "Bearer token", Host: "ignored.example" });
  const fallback = plain(bg.context.drmForItem({ encrypted: true, kind: "hls" }, 99));
  assert.equal(fallback.system, "widevine");
  assert.deepEqual(fallback.pssh, []);
});

test("a Klippo with DRM credentials enables protected HLS/DASH streams and sends DRM metadata", async () => {
  const downloads = [];
  const bg = loadBackground({
    api: {
      "runtime.sendNativeMessage": async (_, msg) => {
        if (msg.action === "config") return { status: "ok", extension_build: 2027010300, drm: true, panel: {} };
        if (msg.action === "download") { downloads.push(plain(msg)); return { status: "ok" }; }
        return { status: "ok" };
      },
      "tabs.get": async id => ({ id, incognito: false, url: "https://example.org/watch", title: "Lesson" }),
      "cookies.getAll": async () => [],
    },
  });
  await bg.context.handleMessage({ type: "get-media", tabId: 7 }, {});
  const item = {
    key: "https://cdn.example.org/master.mpd", url: "https://cdn.example.org/master.mpd", kind: "dash",
    mime: "application/dash+xml", encrypted: true, duration: 60, size: 1000,
    drm: { system: "widevine", scheme: "cenc", pssh: ["QUJDRA=="], license_url: "https://license.example/wv" }, time: Date.now(),
  };
  await bg.context.addMedia(7, item, true);
  const rows = plain(bg.context.visibleItems(7));
  assert.equal(rows.length, 1);
  assert.equal(rows[0].disabled, false);
  assert.match(rows[0].note, /DRM-protected/);
  assert.equal(rows[0].encrypted, true);
  const response = await bg.context.sendMedia(7, item.key, "", "", false, undefined);
  assert.equal(response.ok, true, JSON.stringify(response));
  assert.equal(downloads.length, 1);
  assert.equal(downloads[0].drm.system, "widevine");
  assert.equal(downloads[0].drm.license_url, "https://license.example/wv");
  assert.deepEqual(downloads[0].drm.pssh, ["QUJDRA=="]);
  // Without the credential capability the same stream stays disabled.
  const plainHost = loadBackground();
  const disabled = plainHost.context.describe(item, 7);
  assert.equal(disabled.disabled, true);
  assert.match(disabled.note, /cannot download/);
});

test("the main-world DRM hook reports EME PSSH and prefers software Widevine over hardware PlayReady", async () => {
  const code = fs.readFileSync(path.join(EXTENSION, "chromium", "drm_main.js"), "utf8");
  const events = [];
  let requested = null;
  function MediaKeySession() {}
  MediaKeySession.prototype.generateRequest = function () { return "requested"; };
  const navigator = {
    requestMediaKeySystemAccess(system, configs) {
      requested = { system, configs };
      if (system === "com.widevine.alpha") return Promise.resolve({});
      return Promise.reject(new Error("unsupported"));
    },
  };
  class CustomEvent { constructor(type, init) { this.type = type; this.detail = init?.detail; } }
  const window = { dispatchEvent(event) { events.push(event); } };
  vm.runInNewContext(code, { navigator, window, MediaKeySession, CustomEvent, DOMException, Promise, ArrayBuffer, Uint8Array, JSON, String, Object, Reflect,
    btoa: value => Buffer.from(value, "binary").toString("base64") });
  // PlayReady is refused when the browser can play software Widevine.
  await assert.rejects(navigator.requestMediaKeySystemAccess("com.microsoft.playready", [{}]), /NotSupportedError/);
  // Hardware robustness is replaced with the Widevine L3 software level.
  await navigator.requestMediaKeySystemAccess("com.widevine.alpha", [{
    initDataTypes: ["cenc"], videoCapabilities: [{ contentType: "video/mp4", robustness: "HW_SECURE_ALL" }],
    audioCapabilities: [{ contentType: "audio/mp4", robustness: "SW_SECURE_CRYPTO" }],
  }]);
  assert.equal(requested.system, "com.widevine.alpha");
  assert.equal(requested.configs[0].videoCapabilities[0].robustness, "SW_SECURE_CRYPTO");
  assert.equal(requested.configs[0].audioCapabilities[0].robustness, "SW_SECURE_CRYPTO");
  // EME init data is reported with the key system.
  const session = new MediaKeySession();
  assert.equal(session.generateRequest("cenc", new Uint8Array([8, 1, 18, 0])), "requested");
  const event = events.find(e => e.type === "klippo-drm-eme");
  assert.ok(event);
  const detail = JSON.parse(event.detail);
  assert.equal(detail.keySystem, "com.widevine.alpha");
  assert.equal(detail.pssh, Buffer.from([8, 1, 18, 0]).toString("base64"));
});

test("the page hook reports raw Widevine license requests and leaves the response untouched", async () => {
  const code = fs.readFileSync(path.join(EXTENSION, "chromium", "playlist_main.js"), "utf8");
  const events = [];
  const body = new Uint8Array(40);
  body.set([8, 1, 18, 30]);
  const native = Promise.resolve({ ok: true });
  const window = { fetch: () => native, dispatchEvent(event) { events.push(event); } };
  class CustomEvent { constructor(type, options) { this.type = type; this.detail = options.detail; } }
  class Request {}
  vm.runInNewContext(code, {
    CustomEvent, window, location: new URL("https://example.org/watch"), document: { baseURI: "https://example.org/watch" },
    URL, TextDecoder, setTimeout, clearTimeout, XMLHttpRequest: Request,
  });
  const result = window.fetch("https://license.example/wv", {
    method: "POST", headers: { Authorization: "Bearer token", "Content-Type": "application/octet-stream" }, body,
  });
  assert.equal(result, native);
  const event = events.find(e => e.type === "klippo-drm-license");
  assert.ok(event);
  const detail = JSON.parse(event.detail);
  assert.equal(detail.url, "https://license.example/wv");
  assert.equal(detail.headers.Authorization, "Bearer token");
  events.length = 0;
  window.fetch("https://api.example.org/save", { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ ok: true }) });
  assert.equal(events.filter(e => e.type === "klippo-drm-license").length, 0);
});
