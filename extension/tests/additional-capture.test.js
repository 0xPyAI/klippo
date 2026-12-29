"use strict";
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { loadBackground, plain, sleep } = require("./harness");
const { Element, Video, dir, panel, page, master, other, item } = require("./panel");
const m = require("./media");
const main = fs.readFileSync(path.join(dir, "playlist_main.js"), "utf8");
const tab = { id: 7, url: page };
const sender = { tab, frameId: 0, documentId: "primary", url: page };
const url = "https://cdn.example.org/movie";
const octet = "application/octet-stream";
const file = Buffer.concat([m.ftyp(), m.box("moov", m.videoTrack(), m.audioTrack()), m.box("mdat", Buffer.alloc(700000))]);
const settle = () => new Promise(resolve => setImmediate(resolve));
class CustomEvent {
  constructor(type, init = {}) { this.type = type; Object.assign(this, init); }
}
const globals = { CustomEvent, AbortController, clearTimeout };

// Use per-test prototypes, so the page bridge cannot hook Node's native APIs.
function attach(ui, get) {
  class LocalResponse extends Response {}
  class LocalURL extends URL {
    static createObjectURL() { return "blob:" + new URL(page).origin + "/" + ++next; }
  }
  class LocalXHR extends Element {
    constructor() { super("xhr"); this.responseType = "json"; }
    open(method, url) { this.responseURL = url; }
    getResponseHeader(key) { return key === "content-type" ? this.type : ""; }
    finish(response, type = "application/json") {
      Object.assign(this, { response, type, status: 200 });
      for (const fn of this.listeners.load) fn.call(this);
    }
  }
  class SourceBuffer {
    appendBuffer(data) { this.value = data; }
  }
  class MediaSource {
    addSourceBuffer() { return new SourceBuffer(); }
  }
  let next = 0;
  const { window, document } = ui;
  window.fetch = async src => {
    const { body, type = octet, status = 200, headers } = get(src);
    const response = new LocalResponse(body, { status, headers: {
      "content-type": type, "content-length": String(body.length), ...headers,
    } });
    Object.defineProperty(response, "url", { value: src });
    return response;
  };
  vm.runInNewContext(main, { window, document, location: new URL(page), URL: LocalURL, TextDecoder, setTimeout,
    clearTimeout, CustomEvent, Blob, Response: LocalResponse, XMLHttpRequest: LocalXHR, MediaSource, SourceBuffer, HTMLVideoElement: Video });
  return { fetch: window.fetch, object: LocalURL.createObjectURL, xhr: new LocalXHR(), MediaSource };
}

function hints(ui) {
  let data;
  ui.receive({ type: "klippo-page-videos" }, {}, value => { data = plain(value); });
  return data.hints;
}

test("unnamed video requires a matching recent browser response, reads only player traffic, and preserves the body", async () => {
  for (const [body, status, mime] of [[file, 200, "video/mp4"], [file.subarray(0, 8192), 206, "video/mp4"],
    [Buffer.concat([m.webm(), Buffer.alloc(700000)]), 200, "video/webm"]]) {
    const headers = status === 206 ? { "content-range": "bytes 0-8191/" + file.length } : {};
    const reads = [];
    const bg = loadBackground({ fetch: async src => { reads.push(src); throw Error("unexpected read"); } });
    const ui = await panel({ globals, handle: msg => bg.context.handleMessage(msg, sender) });
    const bridge = attach(ui, () => ({ body, status, headers }));
    const message = { type: "video-signature", url, mime };
    assert.equal((await bg.context.handleMessage(message, sender)).ok, false);
    const received = { method: "GET", url, requestId: "observe", type: "xmlhttprequest", tabId: 7, frameId: 0,
      documentId: "primary", statusCode: status, documentUrl: page,
      responseHeaders: Object.entries({ "content-type": octet, "content-length": String(body.length), ...headers })
        .map(([name, value]) => ({ name, value })) };
    for (const listener of bg.listeners["webRequest.onHeadersReceived"]) listener(received);
    for (const mismatch of [{ frameId: 1 }, { documentId: "stale" }]) {
      assert.equal((await bg.context.handleMessage(message, { ...sender, ...mismatch })).ok, false);
    }
    assert.deepEqual(Buffer.from(await (await bridge.fetch(url)).arrayBuffer()), body);
    await sleep(25);
    const result = plain(bg.context.visibleItems(tab.id));
    assert.deepEqual(ui.messages.filter(m => m.type === message.type).map(plain), [message]);
    assert.equal(result.length, 1);
    assert.equal(result[0].size, status === 206 ? file.length : body.length);
    assert.equal(result[0].kind, "file");
    assert.equal((await bg.context.handleMessage(message, sender)).ok, false);
    assert.deepEqual(reads, []);
  }
});

test("unnamed binary detection rejects fragments, encryption, non-video payloads, partial ranges and POST", async () => {
  const ui = await panel({ globals });
  const data = [
    { body: m.webm({ encrypted: true }) },
    { body: Buffer.concat([m.ftyp(), m.box("moov", m.videoTrack()), m.box("moof"), m.box("mdat", "sample")]) },
    { body: Buffer.concat([m.ftyp(), m.box("moov", m.videoTrack({ codec: "encv" })), m.box("mdat", "a")]) },
    { body: Buffer.concat([m.ftyp(), m.box("moov", m.audioTrack()), m.box("mdat", "a")]) },
    { body: Buffer.concat([m.ftyp(), m.box("moov", m.videoTrack())]) },
    { body: file, status: 206, headers: { "content-range": "bytes 3-7/8888888" } },
    { body: file, headers: { "content-disposition": "attachment" } },
    { body: file, method: "POST" }, { body: file, type: "text/html" },
  ];
  const api = attach(ui, () => data.shift());
  while (data.length) {
    await (await api.fetch(url, { method: data[0].method })).arrayBuffer();
    await settle();
  }
  assert.deepEqual(ui.messages.filter(m => m.type === "video-signature"), []);
});

test("known player fields in script, setup, XHR and JSON GET provide hints only on demand", async () => {
  const script = Object.assign(new Element("script"), { textContent: JSON.stringify({ props: { pageProps: {
    playerConfig: { sources: [{ file: master }], password: "private" }, unrelated: { src: "/no.mp4" },
  } } }) });
  const setup = new Element("video");
  setup.setAttribute("data-setup", JSON.stringify({ sources: [{ src: "/feed", type: "mp4" }] }));
  const ui = await panel({ globals, metadata: [script, setup] });
  const query = ui.document.querySelectorAll;
  ui.document.querySelectorAll = s => s.includes("application/json") ? [script, setup] : query(s);
  const video = "https://cdn.example.org/v/one.mp4";
  const api = attach(ui, () => ({ type: "application/json", body: JSON.stringify({
    data: { playback: { sources: [{ url: video }, { file: "//u:p@cdn.example.org/private.mp4" }, { file: "blob:s" },
      { drm: true, file: "/protected.mp4" }], unrelated: { src: "/poster.mp4" } } },
  }) }));
  await (await api.fetch("https://cdn.example.org/api/player")).json();
  const xhr = api.xhr;
  xhr.open("GET", "https://cdn.example.org/api/playback");
  xhr.finish({ video: { dashUrl: "/stream", key: "never expose" } });
  await sleep(15);
  assert.deepEqual(ui.reports(), []);
  assert.deepEqual(ui.downloads(), []);
  assert.deepEqual(hints(ui).map(h => [h.url, h.kind]).sort(), [[master, "hls"], ["https://lessons.example.org/feed", "file"],
    [video, "file"], ["https://cdn.example.org/stream", "dash"]].sort());
  assert.doesNotMatch(JSON.stringify(hints(ui)), /private|poster|never expose/);
  ui.window.fire("pagehide");
  assert.equal(hints(ui).length, 2);
});

test("embedded player hints retain frame identity, deduplicate and expire on frame navigation", async () => {
  const frame = { tab, frameId: 8, url: "https://embed.example.org/watch", documentId: "before" };
  const metadata = [Object.assign(new Element("meta"), { property: "og:video", content: master })];
  const fetches = [];
  const bg = loadBackground({ api: {
    "tabs.get": async () => tab,
    "tabs.sendMessage": async (id, msg, options) => {
      if (options?.frameId === 0) return { page, hints: [] };
      child.receive(msg, {}, () => {});
    },
  }, fetch: async address => { fetches.push(address); throw Error("no check"); } });
  const child = await panel({ metadata, frameId: 8, url: frame.url, handle: msg => bg.context.handleMessage(msg, frame) });
  const hints = (await bg.context.handleMessage({ type: "page-suggestions", tabId: tab.id }, {})).items;
  assert.equal(hints.length, 1);
  assert.equal(hints[0].frameId, 8);
  assert.equal(hints[0].url, master);
  assert.match(hints[0].text, /Embedded/);
  frame.documentId = "after";
  const check = { type: "check-page-video", tabId: tab.id, key: hints[0].key, page };
  assert.equal((await bg.context.handleMessage(check, {})).ok, false);
  assert.deepEqual(fetches, []);
});

test("HLS compaction retains dependencies in declaration order while omitting unused definitions", async () => {
  const body = '#EXTM3U\n#EXT-X-DEFINE:NAME="private",VALUE="private"\n' +
    '#EXT-X-DEFINE:QUERYPARAM="sig"\n#EXT-X-DEFINE:NAME="folder",VALUE="v/{$sig}"\n' +
    '#EXT-X-STREAM-INF:BANDWIDTH=200000\n{$folder}/video.m3u8';
  const ui = await panel({ globals });
  const api = attach(ui, () => ({ body, type: "application/vnd.apple.mpegurl" }));
  assert.equal(await (await api.fetch(master)).text(), body);
  await sleep(20);
  const compact = ui.messages.find(m => m.type === "player-playlist").text;
  assert.doesNotMatch(compact, /private/);
  const bg = loadBackground();
  const expanded = bg.context.hlsVariants(compact.split("\n"), master);
  assert.equal(expanded.at(-1), "v/a+b/video.m3u8");
});

test("a player's appended buffer selects its own HLS parent when two streams share a frame", async () => {
  const a = new Video({}), b = new Video({}, 750);
  const ui = await panel({ videos: [a, b], items: [item(master), item(other)], globals });
  const playlist = new URL("v/720.m3u8", other).href;
  const part = new URL("part.ts", playlist).href;
  const api = attach(ui, address => address === part ? { body: "data", type: "video/mp2t" } :
    { body: address === other ? "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=50\nv/720.m3u8" :
      "#EXTM3U\n#EXT-X-TARGETDURATION:10\n#EXTINF:10,\npart.ts\n#EXT-X-ENDLIST",
      type: "application/vnd.apple.mpegurl" });
  for (const src of [other, playlist]) await (await api.fetch(src)).text();
  await sleep(20);
  const stream = new api.MediaSource();
  b.window = ui.window;
  b.currentSrc = api.object(stream);
  const buffer = stream.addSourceBuffer("video/mp4");
  const data = new Uint8Array(await (await api.fetch(part)).arrayBuffer());
  buffer.appendBuffer(data);
  assert.equal(buffer.value, data);
  ui.document.fire("playing", b, { composedPath: () => [b] });
  ui.hover(800, b);
  ui.main.fire("click");
  assert.deepEqual(ui.downloads(), [other]);
});

test("a complete fetched Blob is mapped to its actual source and a declared player cannot invent a download", async () => {
  const a = new Video({}), b = new Video({}, 750);
  const ui = await panel({ videos: [a, b], items: [item(master), item(other)], globals });
  const api = attach(ui, () => ({ body: file, type: "video/mp4" }));
  b.window = ui.window;
  b.currentSrc = api.object(await (await api.fetch(other)).blob());
  ui.hover(800, b);
  ui.main.fire("click");
  assert.deepEqual(ui.downloads(), [other]);
  a.window = ui.window;
  a.hls = { url: "https://untrusted.example.org/fake.m3u8" };
  ui.hover(100, a);
  ui.main.fire("click");
  assert.deepEqual(ui.downloads(), [other]);
  assert.deepEqual(ui.reports(), []);
});

test("duration and resolution narrow a single rendition group, ambiguous players still ask", async () => {
  for (const [duration, height, expected] of [[9, 360, [master]], [25, 360, [other]], [9, 720, [master]], [8, 0, []], [8, 720, [other]], [10, 360, []]]) {
    const a = Object.assign(new Video({}), { duration, videoHeight: height, videoWidth: 1280 });
    const b = new Video({}, 750);
    const ui = await panel({ videos: [a, b], items: [{ ...item(master), duration: 9, height: 360 },
      { ...item(other), duration: duration === 10 ? 0 : duration === 8 ? 9 : 25, height: 720 }], globals });
    ui.hover(100, a);
    ui.main.fire("click");
    assert.deepEqual(ui.downloads(), expected);
  }
});

test("only complete, unencrypted Blob files are saved locally with bounded reads and a sanitized name", async () => {
  const tail = Buffer.concat([m.ftyp(), m.box("mdat", Buffer.alloc(800000)), m.box("moov", m.videoTrack())]);
  for (const [body, type] of [[file, "mp4"], [tail, "mp4"], [m.webm(), "webm"], [m.webm({ encrypted: true })],
    [Buffer.concat([m.ftyp(), m.box("moov", m.videoTrack())])],
    [Buffer.concat([m.ftyp(), m.box("moov", m.videoTrack({ codec: "encv" })), m.box("mdat", "data")])],
    [Buffer.concat([m.ftyp(), m.box("moov", m.audioTrack()), m.box("mdat", "data")])],
    [file.subarray(0, 520)], [m.webm().subarray(0, -80)]]) {
    const video = new Video({});
    const { fetch, requests } = m.server({ [video.currentSrc]: body });
    const ui = await panel({ videos: [video], globals: { ...globals, fetch } });
    const create = ui.document.createElement;
    const clicks = [];
    ui.document.title = "Lesson / 1";
    ui.document.createElement = name => name !== "a" ? create(name) : {
      click() { clicks.push([this.href, this.download]); }, remove() {},
    };
    ui.hover();
    await sleep(12);
    ui.tick();
    assert.ok(requests.length && requests.length <= 7);
    assert.ok(requests.every(r => r.url === video.currentSrc && /^bytes=\d+-\d+$/.test(r.init.headers.Range)));
    assert.deepEqual(clicks, []);
    ui.main.fire("click");
    assert.deepEqual(clicks, type ? [[video.currentSrc, "Lesson _ 1." + type]] : []);
    video.currentSrc = "blob:https://lessons.example.org/changed";
    ui.main.fire("click");
    assert.equal(clicks.length, type ? 1 : 0);
    assert.deepEqual(ui.downloads(), []);
  }
});

test("protected video, device feeds, foreign Blobs and excluded sites never trigger local reads", async () => {
  for (const [props, config] of [[{ mediaKeys: {} }], [{ srcObject: {} }], [{ currentSrc: "blob:https://cdn.example.org/file" }],
    [{}, { exceptions: ["lessons.example.org"] }]]) {
    const video = Object.assign(new Video({}), props);
    const { fetch, requests } = m.server({ [video.currentSrc]: file });
    const ui = await panel({ videos: [video], globals: { ...globals, fetch }, config });
    ui.hover();
    await settle();
    assert.equal(requests.length, 0);
  }
});

test("an unnamed MP4 with moov at the end is recognized from a player-owned buffer or Blob without a second GET", async () => {
  const tail = Buffer.concat([m.ftyp(), m.box("mdat", Buffer.alloc(800000)), m.box("free"), m.box("moov", m.videoTrack())]);
  for (const method of ["blob", "arrayBuffer", "xhr"]) {
    const ui = await panel({ globals });
    let reads = 0;
    const api = attach(ui, () => { reads++; return { body: tail }; });
    if (method === "xhr") {
      api.xhr.open("GET", url);
      api.xhr.responseType = "blob";
      api.xhr.finish(new Blob([tail]), octet);
    } else {
      const response = await api.fetch(url);
      const result = await response[method]();
      assert.equal(result.byteLength || result.size, tail.length);
    }
    await sleep(25);
    assert.equal(reads, method === "xhr" ? 0 : 1);
    assert.deepEqual(ui.messages.filter(m => m.type === "video-signature").map(plain),
      [{ type: "video-signature", url, mime: "video/mp4" }]);
  }
});

test("a public page cannot offer checks against local devices, loopback or insecure metadata targets", () => {
  const { context: bg } = loadBackground();
  for (const host of ["localhost", "local", "127.0.0.1", "[::1]", "[::ffff:127.0.0.1]", "[fd00::1]",
    "[fe80::1]", "192.168.2.45", "10.0.0.1", "172.17.1.1", "169.254.1.2", "sample.local"]) {
    const here = "https://" + host + "/video";
    assert.equal(bg.safeSuggestion(here, page, page), false);
    assert.equal(bg.safeSuggestion(here, page, here), false);
    assert.equal(bg.safeSuggestion(here, here, here), true);
  }
  assert.equal(bg.safeSuggestion("http://cdn.example.org/movie.mp4", page, page), false);
  assert.equal(bg.safeSuggestion(url, page, page), true);
});
