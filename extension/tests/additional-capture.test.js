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
function attach(ui, get, location = new URL(page)) {
  class LocalResponse extends Response {}
  class LocalURL extends URL {
    static createObjectURL() { return "blob:" + new URL(page).origin + "/" + ++next; }
  }
  class LocalReader {
    get result() { return this.data; }
    readAsArrayBuffer(blob) {
      return blob.arrayBuffer().then(value => { this.data = new Uint8Array(value).slice().buffer; });
    }
  }
  class LocalEvents extends Element {
    constructor(url) { super("events"); this.url = url; }
    close() { this.closed = true; }
  }
  class LocalXHR extends Element {
    get response() { return this.data; }
    set response(value) { this.data = value; }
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
  window.Response = LocalResponse;
  window.Blob = class LocalBlob extends Blob {};
  window.File = class LocalFile extends Blob {
    constructor(parts, name, options) { super(parts, options); this.name = name; }
  };
  window.Uint8Array = class LocalBytes extends Uint8Array {};
  class LocalPort extends Element {
    postMessage(value, transfer = []) {
      const data = structuredClone(value, { transfer });
      queueMicrotask(() => this.target.fire("message", this.target, { data, isTrusted: true }));
    }
  }
  window.MessageChannel = class LocalChannel {
    constructor() {
      this.port1 = new LocalPort("port1");
      this.port2 = new LocalPort("port2");
      this.port1.target = this.port2;
      this.port2.target = this.port1;
    }
  };
  window.EventSource = LocalEvents;
  window.WebSocket = class LocalSocket extends LocalEvents {};
  window.structuredClone = structuredClone;
  window.fetch = async src => {
    const data = get(src);
    const { body, type = octet, status = 200, headers, final } = data?.then ? await data : data;
    const response = new LocalResponse(body, { status, headers: {
      "content-type": type, "content-length": String(body.length), ...headers,
    } });
    Object.defineProperty(response, "url", { value: final || src });
    return response;
  };
  vm.runInNewContext(main, { window, document, location, URL: LocalURL, TextDecoder, setTimeout,
    clearTimeout, CustomEvent, Blob, atob, TransformStream, WritableStream, AbortSignal, FileReader: LocalReader,
    Response: LocalResponse, XMLHttpRequest: LocalXHR, MediaSource, SourceBuffer, HTMLVideoElement: Video });
  return { fetch: window.fetch, object: LocalURL.createObjectURL, xhr: new LocalXHR(), MediaSource, Response: window.Response,
    Blob: window.Blob, File: window.File, clone: window.structuredClone, Reader: LocalReader,
    get Bytes() { return window.Uint8Array; }, get Channel() { return window.MessageChannel; } };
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

test("player POST JSON and nested lesson responses suggest only known video fields without replay", async () => {
  const video = url + ".mp4";
  const nested = { data: { course: { lessons: { edges: [{ node: {
    url: "/poster.mp4", playback: { sources: [{ file: video }, { file: "/locked.mp4", drm: true }] },
  } }] } } } };
  for (const method of ["GET", "POST"]) {
    const ui = await panel({ globals });
    const calls = [];
    const api = attach(ui, address => {
      calls.push(address);
      return { type: "application/json", body: JSON.stringify(nested) };
    });
    const endpoint = "https://cdn.example.org/api/" + (method === "POST" ? "gql" : "graphql");
    const body = await (await api.fetch(endpoint, { method, body: "private input" })).json();
    assert.deepEqual(body, nested);
    const xhr = api.xhr;
    xhr.open(method, "https://cdn.example.org/playback");
    xhr.finish({ data: { lecture: { player: { sources: [{ src: other }] } } } });
    await sleep(20);
    assert.deepEqual(hints(ui).map(h => h.url).sort(), [video, other].sort());
    assert.deepEqual(calls, [endpoint]);
    assert.deepEqual(ui.downloads(), []);
    assert.deepEqual(ui.reports(), []);
    assert.doesNotMatch(JSON.stringify(ui.messages), /private input|poster|locked/);
  }
});

test("POST forms, manifests and unrelated JSON endpoints never become a video request", async () => {
  const ui = await panel({ globals });
  const api = attach(ui, () => ({ type: "application/json", body: JSON.stringify({ player: { file: master } }) }));
  await (await api.fetch("https://cdn.example.org/contact", { method: "POST" })).json();
  await (await api.fetch("https://cdn.example.org/graphql", { method: "PUT" })).json();
  api.xhr.open("POST", master);
  api.xhr.responseType = "text";
  api.xhr.finish("#EXTM3U\n#EXT-X-TARGETDURATION:5\none.ts", "application/vnd.apple.mpegurl");
  await sleep(20);
  assert.deepEqual(hints(ui), []);
  assert.equal(ui.messages.some(m => ["video-signature", "player-playlist"].includes(m.type)), false);
});

async function twoPlayers({ first = master, second = other, parts, manifest, reverse = false, dash = false, consume }) {
  const a = new Video({}), b = new Video({}, 750);
  const items = [first, second].map(src => dash ? { ...item(src), type: "mpd", kind: "dash" } : item(src));
  const ui = await panel({ videos: [a, b], items, globals });
  const api = attach(ui, src => parts.includes(src) ? { body: "data", type: "video/mp4" } :
    { body: manifest(src), type: dash ? "application/dash+xml" : "application/vnd.apple.mpegurl" });
  for (const src of reverse ? [first, second] : [second, first]) await (await api.fetch(src)).text();
  await sleep(25);
  const stream = new api.MediaSource();
  b.window = ui.window;
  b.currentSrc = api.object(stream);
  const buffer = stream.addSourceBuffer("video/mp4");
  for (const part of parts) {
    const response = await api.fetch(part);
    const bytes = consume ? await consume(response, api) : new Uint8Array(await response.arrayBuffer());
    buffer.appendBuffer(bytes);
  }
  ui.document.fire("playing", b, { composedPath: () => [b] });
  ui.hover(800, b);
  ui.main.fire("click");
  return ui;
}

test("shared HLS intros never auto-select the last playlist or displace unique playback evidence", async () => {
  const ad = "https://cdn.example.org/intro.ts";
  const own = new URL("own.ts", other).href;
  const manifest = () => "#EXTM3U\n#EXT-X-TARGETDURATION:10\n#EXTINF:10,\n" + ad + "\n#EXTINF:10,\nown.ts\n#EXT-X-ENDLIST";
  for (const reverse of [true, false]) {
    const unsure = await twoPlayers({ parts: [ad], manifest, reverse });
    assert.deepEqual(unsure.downloads(), []);
    assert.equal(unsure.rows().length, 2);
    for (const parts of [[ad, own], [own, ad]]) {
      assert.deepEqual((await twoPlayers({ parts, manifest, reverse })).downloads(), [other]);
    }
  }
});

test("variable HLS paths and DASH templates, base URLs and lists identify the correct player", async () => {
  const own = new URL("own.ts", other).href;
  const hls = await twoPlayers({ parts: [own], manifest: () =>
    '#EXTM3U\n#EXT-X-DEFINE:NAME="path",VALUE="own"\n#EXT-X-TARGETDURATION:5\n#EXTINF:5,\n{$path}.ts\n#EXT-X-ENDLIST' });
  assert.deepEqual(hls.downloads(), [other]);
  const first = "https://cdn.example.org/a/manifest.mpd", second = "https://cdn.example.org/b/manifest.mpd";
  for (const [template, part] of [
    ['<SegmentTemplate media="v-$RepresentationID$-$Number%05d$.m4s"/>', "v-7-00001.m4s"],
    ['<SegmentTemplate media="$Bandwidth$/$Time$.m4s?x=a&amp;y=b"/>', "46000/750.m4s?x=a&y=b"],
    ['<SegmentList><SegmentURL media="intro.m4s"/></SegmentList>', "intro.m4s"],
  ]) {
    const ui = await twoPlayers({ first, second, dash: true, parts: [new URL("renditions/" + part, second).href],
      manifest: () => '<MPD type="static"><Period><BaseURL>renditions/</BaseURL><AdaptationSet mimeType="video/mp4">' +
        template + '<Representation id="7" bandwidth="46000"/></AdaptationSet></Period></MPD>' });
    assert.deepEqual(ui.downloads(), [second]);
  }
});

function binaryPlayer() {
  const bg = loadBackground({ fetch: async () => { throw Error("no network"); } });
  let reply;
  return panel({ globals, handle: msg => bg.context.handleMessage(msg, sender) }).then(ui => {
    const bridge = attach(ui, () => reply);
    return {
      items: () => plain(bg.context.visibleItems(7)),
      async read(src, body, range, etag, extra, consume, wire = body) {
        const headers = { ...(range && { "content-range": range }), ...(etag && { etag }), ...extra };
        const status = range ? 206 : 200;
        reply = { body: wire, status, headers: { "content-length": String(body.length), ...headers } };
        const received = { method: "GET", url: src, requestId: "observe", type: "xmlhttprequest", tabId: 7,
          frameId: 0, documentId: "primary", statusCode: status, documentUrl: page,
          responseHeaders: Object.entries({ "content-type": octet, "content-length": String(body.length), ...headers })
            .map(([name, value]) => ({ name, value })) };
        for (const listener of bg.listeners["webRequest.onHeadersReceived"]) listener(received);
        const response = await bridge.fetch(src);
        const output = consume ? await consume(response, bridge) : await response.arrayBuffer();
        assert.deepEqual(Buffer.from(output), body);
        await sleep(20);
      },
    };
  });
}

test("binary player endpoints require a complete video signature, including extended-size media boxes", async () => {
  const wide = Buffer.alloc(16);
  wide.writeUInt32BE(1);
  wide.write("mdat", 4);
  wide.writeBigUInt64BE(700016n, 8);
  const moov = m.box("moov", m.videoTrack());
  const mdat = Buffer.concat([wide, Buffer.alloc(700000)]);
  for (const [suffix, body] of [[".php", file], [".bin", Buffer.concat([m.ftyp(), wide, Buffer.alloc(700000), moov])],
    [".dat", Buffer.concat([m.ftyp(), moov, mdat])]]) {
    const player = await binaryPlayer();
    await player.read(url + suffix, body);
    assert.equal(player.items()[0]?.size, body.length);
  }
  wide.writeBigUInt64BE(9223372036854775808n, 8);
  const player = await binaryPlayer();
  await player.read(url + ".dat", Buffer.concat([m.ftyp(), moov, wide, Buffer.alloc(700000)]));
  await player.read(url + ".php", Buffer.alloc(700000));
  await player.read(url + ".zip", file);
  assert.deepEqual(player.items(), []);
});

test("match separate MP4 header and index ranges in either order, including above 4 GiB", async () => {
  const moov = m.box("moov", m.videoTrack());
  const large = Buffer.alloc(16);
  large.writeUInt32BE(1);
  large.write("mdat", 4);
  large.writeBigUInt64BE(5000000000n, 8);
  const head = Buffer.concat([m.ftyp(), large, Buffer.alloc(1024)]);
  const end = m.ftyp().length + 5000000000;
  const size = end + moov.length;
  const tail = Buffer.concat([Buffer.alloc(1024), moov]);
  for (const variant of ["normal", "reversed", "validator", "address", "total", "offset", "length"]) {
    const player = await binaryPlayer();
    const first = () => player.read(url, head, "bytes 0-" + (head.length - 1) + "/" + size, "one");
    const start = size - tail.length;
    const last = () => player.read(variant === "address" ? url + "?different" : url, tail,
      "bytes " + (start + (variant === "length" ? 2 : variant === "offset" ? -1 : 0)) + "-" +
        (size - 1 - (variant === "offset" ? 1 : 0)) + "/" + (size + (variant === "total" ? 1 : 0)),
      variant === "validator" ? "two" : "one");
    const reversed = variant === "reversed";
    await (reversed ? last() : first());
    assert.equal(player.items().length, 0);
    await (reversed ? first() : last());
    assert.equal(player.items()[0]?.size, reversed || variant === "normal" ? size : undefined, variant);
  }
});

test("inline video uses bounded checks and a local Blob only on click, never a background message", async () => {
  for (const [body, type, ok] of [[file, "mp4", true], [m.webm(), "webm", true], [m.webm({ encrypted: true }), "webm"],
    [m.webm(), "mp4"], [file.subarray(0, 512), "mp4"], [m.box("moov", m.audioTrack()), "mp4"]]) {
    const video = new Video({});
    video.currentSrc = "data:video/" + type + ";base64," + body.toString("base64");
    const ui = await panel({ videos: [video], globals: { ...globals, atob, Blob } });
    const links = [];
    const create = ui.document.createElement;
    ui.document.createElement = tag => tag !== "a" ? create(tag) : { click() { links.push(this.href); }, remove() {} };
    ui.hover();
    await sleep(18);
    ui.tick();
    assert.equal(links.length, 0);
    ui.main.fire("click");
    assert.equal(links.length, ok ? 1 : 0);
    assert.doesNotMatch(JSON.stringify(ui.messages), /data:video|base64/);
    if (ok) {
      assert.match(links[0], /^blob:/);
      assert.deepEqual(Buffer.from(await (await fetch(links[0])).arrayBuffer()), body);
      URL.revokeObjectURL(links[0]);
    }
  }
});

test("long playlists keep opening segment ambiguity after the rolling cache fills", async () => {
  const start = "https://cdn.example.org/common.ts";
  const manifest = () => "#EXTM3U\n#EXT-X-TARGETDURATION:10\n#EXTINF:10,\n" + start + "\n" +
    Array.from({ length: 950 }, (_, i) => "#EXTINF:10,\n" + i + ".ts").join("\n") + "\n#EXT-X-ENDLIST";
  const ui = await twoPlayers({ parts: [start], manifest });
  assert.deepEqual(ui.downloads(), []);
  assert.equal(ui.rows().length, 2);
});

test("a redirected child imports variables and identifies a redirected video request after the menu appears", async () => {
  const a = new Video({}), b = new Video({}, 750);
  const ui = await panel({ videos: [a, b], items: [item(master), item(other)], globals });
  const child = new URL("playlist/index.m3u8", other).href;
  const final = "https://edge.example.org/renamed/720.m3u8";
  const segment = new URL("signed/1.m4s", final).href;
  const api = attach(ui, src => {
    if (src === other) return { type: "application/vnd.apple.mpegurl",
      body: '#EXTM3U\n#EXT-X-DEFINE:NAME="sub",VALUE="signed"\n#EXT-X-STREAM-INF:BANDWIDTH=50\nplaylist/index.m3u8' };
    if (src === child) return { type: "application/vnd.apple.mpegurl", final,
      body: '#EXTM3U\n#EXT-X-DEFINE:IMPORT="sub"\n#EXT-X-TARGETDURATION:10\n#EXTINF:10,\n{$sub}/1.m4s\n#EXT-X-ENDLIST' };
    assert.equal(src, segment);
    return { type: "video/mp4", final: "https://storage.example.org/opaque", body: "media" };
  });
  for (const src of [other, child]) {
    await (await api.fetch(src)).text();
    await sleep(20);
  }
  const stream = new api.MediaSource();
  b.window = ui.window;
  b.currentSrc = api.object(stream);
  const buffer = stream.addSourceBuffer("video/mp4");
  ui.hover(800, b);
  buffer.appendBuffer(await (await api.fetch(segment)).arrayBuffer());
  ui.main.fire("click");
  assert.deepEqual(ui.downloads(), [other]);
});

test("changing only the private query on an HLS map keeps its boundary without posting the query", async () => {
  const body = '#EXTM3U\n#EXT-X-MAP:URI="header?sig=private-a"\n#EXTINF:3,\na.m4s\n' +
    '#EXT-X-MAP:URI="header?sig=private-b"\n#EXTINF:3,\nb.m4s\n#EXT-X-ENDLIST';
  const ui = await panel({ globals });
  const api = attach(ui, () => ({ body, type: "application/vnd.apple.mpegurl" }));
  assert.equal(await (await api.fetch(master)).text(), body);
  await sleep(20);
  const compact = ui.messages.find(m => m.type === "player-playlist").text;
  assert.doesNotMatch(compact, /private/);
  assert.match(compact, /a\.m4s\n#EXT-X-DISCONTINUITY\n#EXT-X-MAP:URI="header"/);
});

test("a player-owned open-ended 206 or long final range can supply the MP4 index without another GET", async () => {
  const suffix = m.box("moov", m.videoTrack());
  const movie = Buffer.concat([m.ftyp(), m.box("mdat", Buffer.alloc(800000)), suffix]);
  for (const mode of ["full", "tail-first", "head-first"]) {
    const player = await binaryPlayer();
    const read = (start, end) => player.read(url, movie.subarray(start, end),
      "bytes " + start + "-" + (end - 1) + "/" + movie.length, "movie");
    const first = () => read(0, 4096);
    const last = () => read(movie.length - 144000, movie.length);
    if (mode === "full") await read(0, movie.length);
    else if (mode === "tail-first") { await last(); await first(); }
    else { await first(); await last(); }
    assert.equal(player.items()[0]?.size, movie.length, mode);
  }
});

test("a large MP4 index requested first keeps its header even when the end is only padding", async () => {
  const moov = m.box("moov", m.videoTrack(), m.box("free", Buffer.alloc(160000)));
  const body = Buffer.concat([m.ftyp(), m.box("mdat", Buffer.alloc(680000)), moov]);
  const player = await binaryPlayer();
  await player.read(url, moov, "bytes " + (body.length - moov.length) + "-" + (body.length - 1) + "/" + body.length);
  assert.equal(player.items().length, 0);
  await player.read(url, body.subarray(0, 4096), "bytes 0-4095/" + body.length);
  assert.equal(player.items()[0]?.size, body.length);
});

test("separate players retain the correct playlist through Fetch clones and streamed chunks", async () => {
  const own = new URL("own.ts", other).href;
  const manifest = () => "#EXTM3U\n#EXT-X-TARGETDURATION:10\n#EXTINF:10,\nown.ts\n#EXT-X-ENDLIST";
  const modes = [
    async r => new Uint8Array(await r.clone().clone().arrayBuffer()),
    async r => (await r.body.getReader().read()).value,
    async r => (await r.clone().body.getReader().read()).value,
    async r => (await r.body.tee()[1].getReader().read()).value,
    async r => (await r.body[Symbol.asyncIterator]().next()).value,
    async r => { r.clone(); return (await r.body.getReader().read()).value.buffer; },
    async r => (await r.blob()).arrayBuffer(),
    async r => (await (await r.blob()).slice().stream().getReader().read()).value,
    async r => (await r.body.getReader().read()).value.slice(),
    async r => (await r.body.pipeThrough(new TransformStream()).getReader().read()).value,
    async (r, api) => new api.Response(r.body).arrayBuffer(),
    async (r, api) => new api.Response(await r.blob()).clone().arrayBuffer(),
    async (r, api) => new api.Blob([await r.arrayBuffer()]).arrayBuffer(),
    async (r, api) => {
      const bytes = await r.arrayBuffer();
      const moved = api.clone(bytes, { transfer: [bytes] });
      assert.equal(bytes.byteLength, 0);
      return moved;
    },
    async r => {
      let bytes;
      await r.body.pipeTo(new WritableStream({ write(chunk) { bytes = chunk; } }));
      return bytes;
    },
    async (r, api) => {
      const reader = new api.Reader();
      await reader.readAsArrayBuffer(await r.blob());
      return reader.result;
    },
    async (r, api) => {
      const { xhr } = api;
      xhr.open("GET", own);
      Object.assign(xhr, { responseType: "arraybuffer", response: new ArrayBuffer(20), readyState: 4, status: 200, type: "video/mp4" });
      return xhr.response; // The player reads the native getter before the extension's load event.
    },
  ];
  if (Response.prototype.bytes) modes.push(r => r.bytes());
  for (const consume of modes) {
    const ui = await twoPlayers({ parts: [own], manifest, consume });
    assert.deepEqual(ui.downloads(), [other], String(consume));
  }
  const copy = await twoPlayers({ parts: [own], manifest, consume: async r => new Uint8Array((await r.body.getReader().read()).value) });
  assert.deepEqual(copy.downloads(), [], "independent data without identity must still ask");
  const mixed = await twoPlayers({ parts: [own], manifest, consume: async (r, api) =>
    new api.Blob([await r.arrayBuffer(), new Uint8Array(8)]).arrayBuffer() });
  assert.deepEqual(mixed.downloads(), [], "mixed-source Blobs stay ambiguous");
});

test("large leading MP4 indexes and padding are bounded and verified before reporting video", async () => {
  const leading = m.box("free", Buffer.alloc(160000));
  const payload = m.box("mdat", Buffer.alloc(700000));
  const movie = m.box("moov", m.videoTrack(), leading);
  for (const [parts, valid] of [
    [[leading, m.box("moov", m.videoTrack()), payload], true],
    [[movie, payload], true],
    [[movie, m.box("free"), payload], true],
    [[m.box("moov", m.videoTrack(), leading, m.box("pssh")), payload], false],
    [[m.box("moov", m.audioTrack(), leading), payload], false],
    [[movie, m.box("moof"), payload], false],
    [[movie, m.box("free", Buffer.alloc(700000))], false],
    [[m.box("free", Buffer.alloc(4 * 1024 * 1024)), movie, payload], false],
  ]) {
    const p = await binaryPlayer();
    const body = Buffer.concat([m.ftyp(), ...parts]);
    await p.read(url + ".bin", body);
    assert.equal(p.items()[0]?.size, valid ? body.length : undefined);
  }
  for (const type of ["blob", "arraybuffer"]) {
    const ui = await panel({ globals });
    const api = attach(ui, () => { throw Error("no extra GET"); });
    api.xhr.open("GET", url);
    api.xhr.responseType = type;
    const body = Buffer.concat([m.ftyp(), movie, payload]);
    api.xhr.finish(type === "blob" ? new Blob([body]) : Uint8Array.from(body).buffer, octet);
    await sleep(25);
    assert.equal(ui.messages.filter(m => m.type === "video-signature").length, 1);
  }
});

test("known GraphQL operation wrappers expose sources without broadening unrelated links", async () => {
  const data = { getLesson: { url: "/not-a-video.mp4", player: { sources: [{ src: master }] } },
    getVideo: { playbackUrl: other }, lessonById: { playback: { sources: [{ file: url + ".mp4" }] } },
    getProfile: { video: { url: "/private.mp4" } }, getVideoBySlug: { drm: true, url: "/protected.mp4" } };
  for (const method of ["GET", "POST"]) {
    const ui = await panel({ globals });
    const api = attach(ui, () => ({ body: JSON.stringify({ data }), type: "application/graphql-response+json" }));
    await (await api.fetch("https://api.example.org/graphql", { method })).json();
    await sleep(20);
    assert.deepEqual(hints(ui).map(v => v.url).sort(), [master, other, url + ".mp4"].sort());
    assert.deepEqual(ui.downloads(), []);
  }
});

test("DASH backup URLs identify the same player without nesting unrelated mirrors", async () => {
  const first = "https://cdn.example.org/a/manifest.mpd", second = "https://cdn.example.org/b/manifest.mpd";
  const manifest = () => '<MPD><BaseURL>primary/</BaseURL><BaseURL>backup/</BaseURL><Period>' +
    '<AdaptationSet mimeType="video/mp4"><SegmentTemplate media="movie-$Number$.m4s"/>' +
    '<Representation id="7" bandwidth="46000"/></AdaptationSet></Period></MPD>';
  for (const folder of ["primary", "backup", "primary/backup"]) {
    const ui = await twoPlayers({ first, second, dash: true, parts: [new URL(folder + "/movie-4.m4s", second).href], manifest });
    assert.deepEqual(ui.downloads(), folder.includes("/") ? [] : [second]);
  }
});

test("unnamed MP4 padding and classic MOV need both an unprotected video index and payload", async () => {
  const index = m.box("moov", m.videoTrack());
  const data = m.box("mdat", Buffer.alloc(700000));
  const padding = m.box("free", Buffer.alloc(163000));
  const image = m.box("ftyp", "avif", Buffer.alloc(4));
  for (const [parts, accept] of [
    [[padding, m.ftyp(), index, data], true], [[m.box("wide"), index, data], true],
    [[index, data], true], [[data, index], true], [[padding, image, index, data], false],
    [[padding, index], false], [[padding, m.box("moov", m.audioTrack()), data], false],
    [[padding, m.box("moov", m.videoTrack({ codec: "encv" })), data], false],
    [[m.box("moof"), index, data], false], [[padding, data], false],
  ]) {
    const player = await binaryPlayer();
    await player.read(url + ".bin", Buffer.concat(parts));
    assert.equal(player.items().length, Number(accept), parts.map(b => b.subarray(4, 8).toString()).join(","));
  }
});

test("streamed GraphQL uses only supported video paths and bounded parts without replaying the operation", async () => {
  const media = "/stream.php?id=12";
  const first = { pending: [{ id: "s", path: ["getLesson", "videoPlayer", "sources"] }], hasNext: true };
  const update = { incremental: [
    { id: "s", items: [{ src: media, type: "video/mp4" }, { src: "/locked.mp4", drm: true }] },
    { path: ["course", "lesson", "video"], data: { player: { file: master } } },
    { path: ["getProfile", "video"], data: { file: "/account.mp4" } },
    { path: ["getLesson"], data: { url: "/poster.mp4" } },
    { id: "missing", data: { file: "/wrong.mp4" } },
  ], completed: [{ id: "s" }], hasNext: false };
  const part = o => "--stage\r\nContent-Type: application/json; charset=utf-8\r\n\r\n" + JSON.stringify(o) + "\r\n";
  const mixed = part(first) + part(update) + '--stage--\r\n';
  const type = 'multipart/mixed; boundary="stage"';
  const endpoint = "https://cdn.example.org/graphql";
  for (const [method, body, mime, expected] of [
    ["POST", mixed, type, [master, url.replace("/movie", media)]],
    ["GET", JSON.stringify(update), "application/graphql-response+json", [master]],
    ["XHR", mixed, type, [master, url.replace("/movie", media)]],
    ["POST", mixed, 'multipart/mixed; boundary="wrong"', []],
    ["POST", mixed, "multipart/mixed", []],
    ["GET", mixed.padEnd(262145), type, []],
    ["OTHER", mixed, type, []],
  ]) {
    const ui = await panel({ globals });
    let reads = 0;
    const bridge = attach(ui, () => { reads++; return { type: mime, body }; });
    if (method === "XHR") {
      bridge.xhr.open("POST", endpoint);
      bridge.xhr.responseType = "text";
      bridge.xhr.finish(body, mime);
    } else {
      const address = method === "OTHER" ? "https://cdn.example.org/profile" : endpoint;
      const resp = await bridge.fetch(address, { method: method === "OTHER" ? "POST" : method });
      assert.equal(await resp.text(), body);
    }
    await sleep(20);
    assert.equal(reads, method === "XHR" ? 0 : 1);
    assert.deepEqual(hints(ui).map(h => h.url).sort(), expected.sort());
    assert.deepEqual(ui.downloads(), []);
    assert.deepEqual(ui.reports(), []);
  }
});

test("a video player in a resolver response needs an explicit media type for an opaque endpoint", async () => {
  const ui = await panel({ globals });
  const api = attach(ui, () => ({ type: "application/json", body: JSON.stringify({ data: { getLesson: {
    videoPlayer: { sources: [{ src: "/watch.php?id=7", type: "video/mp4" }, { src: "/unknown.php" },
      { src: "/login.php", type: "text/html" }, { src: "/bad.zip", type: "video/mp4" }] },
  } } }) }));
  await (await api.fetch("https://cdn.example.org/v1/resolve", { method: "POST" })).json();
  await sleep(20);
  assert.deepEqual(hints(ui), [{ url: "https://cdn.example.org/watch.php?id=7", kind: "file", mime: "video/mp4" }]);
  assert.deepEqual(ui.downloads(), []);
});

function containerSamples(video) {
  const avi = Buffer.alloc(400000);
  avi.write("RIFF");
  avi.writeUInt32LE(avi.length - 8, 4);
  avi.write("AVI LIST", 8);
  avi.writeUInt32LE(116, 16);
  avi.write("hdrlavih", 20);
  avi.write("strh", 80);
  avi.writeUInt32LE(48, 84);
  avi.write(video ? "vids" : "auds", 88);
  avi.write("LIST", 136);
  avi.write("movi", 144);
  const flv = Buffer.alloc(400000);
  flv.set([70, 76, 86, 1, video ? 5 : 4, 0, 0, 0, 9]);
  flv.set([video ? 9 : 8, 0, 0, 16], 13);
  flv[24] = 0x17;
  const mpg = Buffer.alloc(400000);
  mpg.set([0, 0, 1, 0xba, 0x44, 0, 4, 0, 4, 1, 0, 0, 3, 0xf8]);
  mpg.set([0, 0, 1, video ? 0xe0 : 0xc0], 20);
  if (video) mpg.set([0, 0, 1, 0xb3], 42);
  const ts = Buffer.alloc(188 * 2400, 0xff);
  for (let i = 0; i < ts.length; i += 188) ts.set([0x47, 0x1f, 0xff, 0x10], i);
  // PAT -> PMT on PID 32 -> video or audio elementary stream on PID 256.
  ts.set([0x47, 0x40, 0, 0x10, 0, 0, 0xb0, 13, 0, 1, 0xc1, 0, 0, 0, 1, 0xe0, 32]);
  ts.set([0x47, 0x40, 32, 0x10, 0, 2, 0xb0, 18, 0, 1, 0xc1, 0, 0, 0xe1, 0, 0xf0, 0,
    video ? 27 : 15, 0xe1, 0, 0xf0, 0], 188);
  ts.set([0x47, 0x41, 0, 0x10, 0, 0, 1, video ? 0xe0 : 0xc0], 376);
  return { avi, flv, mpg, ts };
}

test("unnamed legacy files require a video stream and transport fragments must never become downloads", async () => {
  for (const [type, sample] of Object.entries(containerSamples(true))) {
    const player = await binaryPlayer();
    await player.read(url + ".bin", sample);
    assert.equal(player.items()[0]?.type, type);
    assert.equal(player.items()[0]?.size, sample.length);
  }
  const rejected = await binaryPlayer();
  for (const [type, audio] of Object.entries(containerSamples(false))) await rejected.read(url + type + ".bin", audio);
  const { ts } = containerSamples(true);
  await rejected.read(url + ".dat", ts, "bytes 0-" + (ts.length - 1) + "/" + (ts.length * 2));
  ts[188 * 6] = 0;
  await rejected.read(url + ".bin", ts);
  assert.deepEqual(rejected.items(), []);
});

test("a zero-length mdat extends to EOF with no Content-Length only after a validated movie index", async () => {
  const data = Buffer.from(file);
  data.writeUInt32BE(0, data.indexOf("mdat") - 4);
  const player = await binaryPlayer();
  const headers = { "content-length": "" };
  await player.read(url + ".bin", data, null, null, headers);
  assert.equal(player.items()[0]?.type, "mp4");
  const unverified = await binaryPlayer();
  await unverified.read(url, Buffer.concat([m.ftyp(), data.subarray(data.indexOf("mdat") - 4)]), null, null, headers);
  await unverified.read(url + ".dat", data.subarray(0, data.indexOf("mdat") + 4), null, null, headers);
  assert.deepEqual(unverified.items(), []);
});

test("streaming player records arrive before EOF without consuming or replaying the player's request", async () => {
  const source = { data: { getLesson: { videoPlayer: { sources: [{ file: master }] } } } };
  for (const [type, record] of [
    ["text/event-stream", "event: next\r\ndata: " + JSON.stringify(source) + "\r\n\r\n"],
    ["application/x-ndjson", "{invalid}\n" + JSON.stringify(source) + "\n"],
    ["application/json-seq", "\x1e" + JSON.stringify(source, null, 2) + "\n"],
  ]) {
    const ui = await panel({ globals });
    let requests = 0, writer;
    const body = new ReadableStream({ start(c) { writer = c; } });
    const bridge = attach(ui, () => { requests++; return { type, body, headers: { "content-length": "" } }; });
    const reply = await bridge.fetch(url + "/graphql", { method: "POST" });
    const result = reply.text();
    const encoded = new TextEncoder().encode(record);
    writer.enqueue(encoded.slice(0, -8));
    await settle();
    assert.deepEqual(hints(ui), []);
    writer.enqueue(encoded.slice(-8));
    await sleep(30);
    const list = hints(ui);
    writer.close();
    assert.equal(await result, record);
    assert.equal(requests, 1);
    assert.deepEqual(list.map(i => i.url), [master], type);
    assert.deepEqual(ui.downloads(), []);
    assert.deepEqual(ui.reports(), []);
  }
});

test("event and line streams stop after 24 records and ignore private, unrelated and protected data", async () => {
  const initial = JSON.stringify({ player: { file: master }, private: "never-share" });
  const extra = JSON.stringify({ player: { file: other } });
  const body = initial + "\n" + "{}\n".repeat(23) + extra + "\n";
  const ui = await panel({ globals });
  const bridge = attach(ui, () => ({ type: "application/ndjson", body }));
  const stream = new ui.window.EventSource(url + "/graphql");
  const unrelated = new ui.window.EventSource("https://cdn.example.org/chat");
  unrelated.fire("message", unrelated, { data: extra });
  stream.fire("next", stream, { data: initial });
  stream.fire("message", stream, { data: JSON.stringify({ player: { drm: true, file: other } }) });
  stream.fire("complete");
  assert.equal(stream.listeners.next.length, 0);
  const streams = Array.from({ length: 5 }, () => new ui.window.EventSource(url + "/player"));
  assert.equal(streams.filter(s => s.listeners.next?.length).length, 4);
  for (const s of streams) {
    s.close();
    assert.ok(s.closed);
    assert.ok(!s.listeners.next?.length);
  }
  stream.fire("next", stream, { data: extra });
  assert.deepEqual(hints(ui).map(i => i.url), [master]);
  assert.equal(await (await bridge.fetch(url + "/player")).text(), body);
  bridge.xhr.open("GET", url + "/player");
  bridge.xhr.responseType = "text";
  bridge.xhr.finish("event: profile\ndata: " + extra + "\n\n", "text/event-stream");
  bridge.xhr.finish("x".repeat(262144) + "\n" + extra, "application/x-ndjson");
  await sleep(25);
  assert.deepEqual(hints(ui).map(i => i.url), [master]);
  assert.doesNotMatch(JSON.stringify(ui.messages), /never-share/);
});

test("inline HLS, XML playlists and quality maps offer only declared, checkable video links", async () => {
  const body = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=100000,CODECS=\"mp4a.40.2\"\naudio.m3u8\n" +
    "#EXT-X-STREAM-INF:BANDWIDTH=800000,RESOLUTION=640x360\n" + master + "\n";
  const smil = '<smil><body><switch><video src="' + master.replace("&", "&amp;") + '"/>' +
    '<ref type="audio/mp4" src="/audio.mp4"/><audio src="/another.mp4"/></switch></body></smil>';
  const xspf = '<playlist xmlns="http://xspf.org/ns/0/"><trackList><track><location><![CDATA[' +
    master + ']]></location></track></trackList></playlist>';
  const json = hls => JSON.stringify({ player: { hls } });
  for (const [type, text, expected] of [
    ["application/json", json(body), [master]],
    ["application/json", json("data:application/vnd.apple.mpegurl;base64," + Buffer.from(body).toString("base64")), [master]],
    ["application/json", json("data:audio/x-mpegurl," + encodeURIComponent(body)), [master]],
    ["application/json", json(body + '#EXT-X-SESSION-KEY:METHOD=SAMPLE-AES,URI="/key"\n'), []],
    ["application/json", json("#EXTM3U\n#EXTINF:4,\nlesson.ts\n#EXT-X-ENDLIST\n"), []],
    ["application/json", JSON.stringify({ player: { sources: { "720p": { file: master }, hd: other, poster: "/ad.mp4" } } }), [master, other]],
    ["application/smil+xml", smil, [master]],
    ["application/smil+xml", '<smil><head><meta base="/classes/"/></head><body><video src="v.mp4"/></body></smil>',
      [new URL("/classes/v.mp4", url).href]],
    ["application/xspf+xml", xspf, [master]],
    ["application/xspf+xml", xspf.replace("xspf.org", "example.org"), []],
    ["application/smil+xml", "<!DOCTYPE smil>" + smil, []],
    ["application/smil+xml", smil.replace("<body>", "<body><Protection/>"), []],
  ]) {
    const ui = await panel({ globals });
    const bridge = attach(ui, () => ({ type, body: text }));
    assert.equal(await (await bridge.fetch(url + "/player")).text(), text);
    await sleep(20);
    assert.deepEqual(hints(ui).map(i => i.url).sort(), expected.sort(), text.slice(0, 100));
    assert.deepEqual(ui.downloads(), []);
    assert.deepEqual(ui.reports(), []);
  }
});

test("a DASH seek track, thumbnail or sparse audio never associates a video element with a second player", async () => {
  const first = "https://cdn.example.org/a/view.mpd", second = "https://cdn.example.org/b/view.mpd";
  const fragment = '<Representation id="r"><SegmentTemplate media="clip-$Number$.m4s"/></Representation>';
  const seek = '<SupplementalProperty schemeIdUri="https://dashif.org/guidelines/trickmode" value="1"/>';
  for (const body of [fragment + seek, fragment.replace("</Representation>", seek + "</Representation>"),
    fragment + '<ContentComponent contentType="audio"/>', fragment.replace('id="r"', 'codecs="mp4a.40.2"'),
    fragment.replace('id="r"', 'mimeType="image/jpeg"')]) {
    const ui = await twoPlayers({ first, second, dash: true, parts: [new URL("clip-1.m4s", second).href],
      manifest: () => '<MPD><Period><AdaptationSet>' + body + '</AdaptationSet></Period></MPD>' });
    assert.deepEqual(ui.downloads(), [], body);
  }
});

test("embedded HLS masters keep their own default audio URL and filter unrelated groups", async () => {
  const playlist = '#EXTM3U\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="sound",NAME="Commentary",URI="commentary.m3u8"\n' +
    '#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="sound",NAME="Original",DEFAULT=YES,URI="audio.m3u8"\n' +
    '#EXT-X-STREAM-INF:BANDWIDTH=700000,AUDIO="sound",RESOLUTION=640x360\nvideo.m3u8\n' +
    '#EXT-X-STREAM-INF:BANDWIDTH=750000,AUDIO="missing"\nother.m3u8\n';
  const ui = await panel({ globals });
  const api = attach(ui, () => { throw Error("must not fetch"); });
  api.object(new api.Blob([playlist], { type: "application/vnd.apple.mpegurl" }));
  await sleep(20);
  const list = hints(ui);
  assert.equal(list.length, 1);
  assert.equal(list[0].url, new URL("video.m3u8", page).href);
  assert.equal(list[0].audio, new URL("audio.m3u8", page).href);
  assert.deepEqual(ui.reports(), []);
});

test("an inline single-file HLS playlist needs every range and a matching complete MP4 response", async () => {
  const map = file.indexOf("mdat") - 4;
  const playlist = '#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXT-X-MAP:URI="show.mp4",BYTERANGE="' + map + '@0"\n' +
    '#EXTINF:4,\n#EXT-X-BYTERANGE:300008@' + map + '\nshow.mp4\n#EXTINF:4,\n#EXT-X-BYTERANGE:400000\nshow.mp4\n#EXT-X-ENDLIST\n';
  async function read(body) {
    const ui = await panel({ globals });
    const bridge = attach(ui, () => ({ type: "application/json", body: JSON.stringify({ player: { hls: body } }) }));
    await (await bridge.fetch(url + "/player")).text();
    await sleep(20);
    return hints(ui);
  }
  for (const invalid of [playlist.replace("@0", "@20"), playlist.replace("300008@" + map, "300008@1"),
    playlist.replace("#EXT-X-ENDLIST", ""), playlist.replace("\nshow.mp4", "\npart.mp4")]) {
    assert.deepEqual(await read(invalid), []);
  }
  const suggestions = await read(playlist);
  assert.equal(suggestions.length, 1);
  assert.equal(suggestions[0].fullBytes, file.length);
  let payload = Buffer.concat([file, Buffer.alloc(20)]);
  const bg = loadBackground({
    api: { "tabs.get": async () => tab, "tabs.sendMessage": async () => ({ page, hints: suggestions }) },
    fetch: async () => new Response(payload, { headers: { "content-type": "video/mp4", "content-length": String(payload.length) } }),
  });
  const send = msg => bg.context.handleMessage({ ...msg, tabId: tab.id }, {});
  const hint = (await send({ type: "page-suggestions" })).items[0];
  const check = () => send({ type: "check-page-video", key: hint.key, page });
  assert.equal((await check()).ok, false);
  payload = file;
  assert.equal((await check()).ok, true);
  const [item] = bg.context.visibleItems(tab.id);
  assert.equal(item.url, url + "/show.mp4");
  assert.equal(item.size, file.length);
});

function completeFragments({ codec, video = true, id = 1, second = 2, index = false } = {}) {
  const word = n => [0, 0, 0, n];
  const track = video ? m.videoTrack({ codec }) : m.audioTrack();
  track.writeUInt32BE(1, track.indexOf("tkhd") + 16);
  const init = m.box("moov", track, m.box("mvex", m.box("trex", word(0), word(1), Buffer.alloc(16))));
  const part = n => m.box("moof", m.box("mfhd", word(0), word(n)),
    m.box("traf", m.box("tfhd", word(0), word(id)), m.box("trun", word(0), word(24))));
  const payload = m.box("mdat", Buffer.alloc(350000));
  return Buffer.concat([m.ftyp(), init, ...(index ? [m.sidx(2, 6)] : []), part(1), payload, part(second), payload]);
}

test("a complete fragmented MP4 is distinct from an init, a media part, or a partial response", async () => {
  for (const index of [false, true]) {
    const player = await binaryPlayer(), body = completeFragments({ index });
    await player.read(url + ".bin", body);
    assert.equal(player.items()[0]?.size, body.length);
    assert.equal(player.items()[0]?.type, "mp4");
  }
  const full = completeFragments();
  const invalid = [completeFragments({ codec: "encv" }), completeFragments({ video: false }),
    completeFragments({ id: 3 }), completeFragments({ second: 5 }), full.subarray(0, -8),
    full.subarray(0, full.lastIndexOf("moof") - 4), full.subarray(full.indexOf("moof") - 4),
    Buffer.concat([full, m.box("pssh")])];
  const player = await binaryPlayer();
  for (const [i, sample] of invalid.entries()) await player.read(url + i + ".bin", sample);
  await player.read(url + "length.bin", full, null, null, { "content-length": String(full.length + 1) });
  await player.read(url + ".dat", full, "bytes 0-" + (full.length - 1) + "/" + (full.length + 100));
  assert.deepEqual(player.items(), []);
});

function wmvFile() {
  const object = (id, size) => {
    const value = Buffer.alloc(size);
    value.write(id, "hex");
    value.writeUInt32LE(size, 16);
    return value;
  };
  const header = object("3026b2758e66cf11a6d900aa0062ce6c", 30);
  const file = object("a1dcab8c47a9cf118ee400c00c205365", 104);
  const stream = object("9107dcb7b7a9cf118ee600c00c205365", 129);
  const data = object("3626b2758e66cf11a6d900aa0062ce6c", 400050);
  header.writeUInt32LE(263, 16);
  header.set([2, 0, 0, 0, 1, 2], 24);
  file.writeUInt32LE(263 + data.length, 40);
  file.writeUInt32LE(100, 56);
  data.writeUInt32LE(100, 40);
  stream.write("c0ef19bc4d5bcf11a8fd00805f5c442b", 24, "hex");
  stream.writeUInt32LE(51, 64);
  stream.writeUInt32LE(720, 78);
  stream.writeUInt32LE(480, 82);
  return Buffer.concat([header, file, stream, data]);
}

test("clear WMV and 192-byte M2TS need complete responses, matching video headers and sound packet structure", async () => {
  const expand = ts => {
    const packets = Buffer.alloc(ts.length / 188 * 192);
    for (let i = 0; i < ts.length; i += 188) packets.set(ts.subarray(i, i + 188), i / 188 * 192 + 4);
    return packets;
  };
  const wmv = wmvFile(), m2ts = expand(containerSamples(true).ts);
  const player = await binaryPlayer();
  for (const [type, body] of Object.entries({ wmv, m2ts })) {
    await player.read(url + type + ".bin", body);
    assert.equal(player.items().find(row => row.type === type)?.size, body.length);
  }
  const denied = await binaryPlayer();
  const locked = wmvFile(), wrong = wmvFile(), broken = Buffer.from(m2ts);
  locked[134 + 73] = 128;
  wrong[134 + 24] = 0;
  broken[4 + 192 * 4] = 0;
  for (const [i, body] of [locked, wrong, wmv.subarray(0, -1), expand(containerSamples(false).ts), broken, m2ts.subarray(0, -4)].entries()) {
    await denied.read(url + i + ".dat", body);
  }
  await denied.read(url + ".bin", m2ts, "bytes 0-" + (m2ts.length - 1) + "/" + (m2ts.length * 2));
  assert.deepEqual(denied.items(), []);
});

test("player WebSockets expose only bounded inbound media hints and detach after close or navigation", async () => {
  const ui = await panel({ globals });
  attach(ui, () => { throw Error("no requests"); });
  const open = path => new ui.window.WebSocket("wss://cdn.example.org" + path);
  const valid = JSON.stringify({ type: "next", payload: { data: { getLesson: {
    videoPlayer: { sources: [{ file: "/lecture.m3u8" }] } } } }, private: "never-share" });
  const extra = JSON.stringify({ player: { file: other } });
  const socket = open("/graphql/socket?auth=never-share");
  let received;
  socket.addEventListener("message", e => { received = e.data; });
  for (const path of ["/chat", "/profile/video", "/notifications/graphql", "/chat/player", "/v1/assets/42"]) {
    const unrelated = open(path);
    assert.ok(!unrelated.listeners.message?.length, path);
    unrelated.fire("message", unrelated, { data: extra });
  }
  for (const data of [Buffer.from(extra), "not json", JSON.stringify({ type: "next", data: { url: other } }),
    JSON.stringify({ player: { drm: true, sources: [other] } }), valid]) socket.fire("message", socket, { data });
  assert.equal(received, valid);
  socket.fire("close");
  socket.fire("message", socket, { data: extra });
  const huge = open("/player");
  huge.fire("message", huge, { data: " ".repeat(262145) + extra });
  assert.equal(huge.listeners.message.length, 0);
  const limited = open("/video");
  for (let i = 0; i < 24; i++) limited.fire("message", limited, { data: "{}" });
  limited.fire("message", limited, { data: extra });
  assert.equal(limited.listeners.message.length, 0);
  assert.deepEqual(hints(ui).map(h => h.url), ["https://cdn.example.org/lecture.m3u8"]);
  assert.doesNotMatch(JSON.stringify(ui.messages), /never-share/);
  assert.deepEqual(ui.downloads(), []);
  const left = open("/lesson");
  ui.window.fire("pagehide");
  assert.equal(left.listeners.message.length, 0);
  assert.deepEqual(hints(ui), []);
});

test("clip, reel and asset API responses recognize scoped video settings and line records", async () => {
  const lesson = JSON.stringify({ data: { getLesson: { videoPlayer: { sources: [{ file: master }] } } } });
  for (const [path, type, body, ok] of [
    ["/api/v1/clip/38", "application/json", lesson, true],
    ["/api/clips/38", "application/json", JSON.stringify({ clip: { src: master } }), true],
    ["/api/asset/88", "application/json", JSON.stringify({ asset: { url: master } }), false],
    ["/api/v2/assets/18", "application/json", lesson, true],
    ["/api/reel/3", "application/jsonl", lesson + "\n{}\n", true],
    ["/reels/2/play", "text/x-ndjson", lesson + "\n{}\n", true],
    ["/api/play/82", "application/x-jsonlines", lesson + "\n{}\n", true],
    ["/api/profile/clip", "application/json", lesson, false],
    ["/inbox", "application/json", lesson, false],
  ]) {
    const ui = await panel({ globals });
    const api = attach(ui, () => ({ type, body }));
    assert.equal(await (await api.fetch("https://cdn.example.org" + path)).text(), body);
    await sleep(20);
    assert.deepEqual(hints(ui).map(h => h.url), ok ? [master] : [], path);
    assert.deepEqual(ui.downloads(), []);
  }
});

test("inline DASH offers complete files and a same-origin sound track from settings, data addresses and Blobs", async () => {
  const body = '<MPD type="static"><BaseURL>https://cdn.example.org/media/</BaseURL><Period>' +
    '<AdaptationSet mimeType="video/mp4"><Representation><BaseURL>film.mp4?a=1&amp;b=2</BaseURL></Representation></AdaptationSet>' +
    '<AdaptationSet mimeType="audio/mp4"><Representation><BaseURL>en.m4a</BaseURL></Representation></AdaptationSet></Period></MPD>';
  const read = async (text, blob) => {
    const ui = await panel({ globals });
    const reply = JSON.stringify({ player: { dash: text } });
    const api = attach(ui, () => ({ type: "application/json", body: reply }));
    if (blob) api.object(new api.Blob([text], { type: "application/dash+xml" }));
    else await (await api.fetch(url + "/player")).text();
    await sleep(20);
    return hints(ui);
  };
  for (const mode of ["json", "blob", "data"]) {
    const list = await read(mode === "data" ? "data:application/dash+xml;base64," + Buffer.from(body).toString("base64") : body, mode === "blob");
    assert.equal(list.length, 1);
    assert.equal(list[0].url, "https://cdn.example.org/media/film.mp4?a=1&b=2");
    assert.equal(list[0].audio, "https://cdn.example.org/media/en.m4a");
    assert.equal(list[0].dashFile, true);
  }
  for (const unsafe of [body.replace("static", "dynamic"), body.replace("film.mp4", "segment.m4s"),
    body.replace("en.m4a", "https://audio.example/en.m4a"), body.replace("<Period>", "<Period/><Period>"),
    ...["ContentProtection", "SegmentTemplate", "SegmentList"].map(tag => body.replace("<Period>", "<Period><" + tag + "/>"))]) {
    assert.deepEqual(await read(unsafe), []);
  }
  const redirect = await read(body.replace("<Period>", "<Location>/real.mpd</Location><Period>"));
  assert.deepEqual(redirect.map(h => h.url), ["https://cdn.example.org/real.mpd"]);
});

test("video ownership follows explicit typed-array copies, files and player message transfers", async () => {
  const own = new URL("single.ts", other).href;
  const manifest = () => "#EXTM3U\n#EXT-X-TARGETDURATION:5\n#EXTINF:5,\nsingle.ts\n#EXT-X-ENDLIST";
  const modes = [
    async (r, api) => new api.Bytes(await r.arrayBuffer()).slice(),
    async (r, api) => new api.Bytes(new api.Bytes(await r.arrayBuffer())),
    async (r, api) => {
      const input = new api.Bytes(await r.arrayBuffer());
      const out = new api.Bytes(input.byteLength);
      out.set(input);
      return out;
    },
    async (r, api) => new api.File([await r.arrayBuffer()], "movie.ts").arrayBuffer(),
    async (r, api) => {
      const data = await r.arrayBuffer();
      const value = api.clone({ payload: { data }, name: "player" }, { transfer: [data] });
      assert.equal(data.byteLength, 0);
      return value.payload.data;
    },
    async (r, api) => {
      const data = await r.arrayBuffer();
      const { port1, port2 } = new api.Channel();
      const bytes = await new Promise(resolve => {
        port1.addEventListener("message", e => {
          if (e.data?.chunk) resolve(e.data.chunk);
        });
        port2.postMessage("start");
        port2.postMessage({ chunk: data }, [data]);
        port1.fire("message", port1, { isTrusted: false, data: "synthetic" });
      });
      assert.equal(data.byteLength, 0);
      port1.fire("close");
      assert.equal(port1.listeners.message.length, 1);
      assert.equal(port2.listeners.message.length, 0);
      return bytes;
    },
  ];
  for (const options of [{ signal: new AbortController().signal }, { preventClose: true }]) {
    modes.push(async r => {
      let bytes, closed = false;
      const sink = new WritableStream({ write(chunk) { bytes = chunk; }, close() { closed = true; } });
      await r.body.pipeTo(sink, options);
      assert.equal(closed, !options.preventClose);
      assert.equal(sink.locked, false);
      return bytes;
    });
  }
  for (const consume of modes) {
    const ui = await twoPlayers({ parts: [own], manifest, consume });
    assert.deepEqual(ui.downloads(), [other], String(consume));
  }
  for (const consume of [
    async (r, api) => {
      const source = new api.Bytes(await r.arrayBuffer());
      const out = new api.Bytes(source.byteLength);
      out.set(source);
      out.set(new api.Bytes(1));
      return out.slice();
    },
    async (r, api) => {
      const source = new api.Bytes(await r.arrayBuffer());
      const out = new api.Bytes(source.byteLength);
      out.set(source.subarray(1));
      return out;
    },
    async (r, api) => new api.File([await r.arrayBuffer(), new Uint8Array(8)], "parts.ts").arrayBuffer(),
  ]) {
    assert.deepEqual((await twoPlayers({ parts: [own], manifest, consume })).downloads(), [], String(consume));
  }
});

test("an aborted pipe keeps native errors, and cloning an envelope never invokes an accessor twice", async () => {
  const ui = await panel({ globals });
  const api = attach(ui, () => ({ body: "data", type: "video/mp4" }));
  const controller = new AbortController();
  controller.abort();
  const r = await api.fetch(url);
  const sink = new WritableStream({ write() { throw Error("pre-aborted stream was read"); } });
  await assert.rejects(r.body.pipeTo(sink, { signal: controller.signal }), { name: "AbortError" });
  assert.equal(sink.locked, false);
  assert.equal(r.body.locked, false);
  let calls = 0;
  const copy = api.clone({ get bytes() { calls++; return 42; } });
  assert.equal(calls, 1);
  assert.equal(copy.bytes, 42);
});

test("streaming fragmented movies validate split headers without consuming, reordering or replaying the input", async () => {
  const full = completeFragments({ index: true });
  const split = bytes => {
    let offset = 0, n = 0;
    return new ReadableStream({ pull(controller) {
      if (offset === bytes.length) return controller.close();
      const end = Math.min(bytes.length, offset + (offset < 550 || offset > 350000 && offset < 350600 ? ++n % 9 + 1 : 1023));
      controller.enqueue(Uint8Array.from(bytes.subarray(offset, end)));
      offset = end;
    } });
  };
  const reader = async r => {
    const chunks = [], input = r.body.getReader();
    for (;;) {
      const part = await input.read();
      if (part.done) break;
      chunks.push(Buffer.from(part.value));
    }
    return Buffer.concat(chunks);
  };
  const modes = {
    reader,
    async iterator(r) {
      const chunks = [];
      for await (const data of r.body) chunks.push(Buffer.from(data));
      return Buffer.concat(chunks);
    },
    async pipe(r) {
      const chunks = [];
      await r.body.pipeTo(new WritableStream({ write(chunk) { chunks.push(Buffer.from(chunk)); } }));
      return Buffer.concat(chunks);
    },
    async tee(r, api) {
      const [a, b] = r.body.tee();
      b.cancel().catch(() => {});
      return new api.Response(a).arrayBuffer();
    },
    rewrap: (r, api) => new api.Response(r.body).arrayBuffer(),
    transform: (r, api) => new api.Response(r.body.pipeThrough(new TransformStream())).arrayBuffer(),
  };
  for (const [mode, consume] of Object.entries(modes)) {
    const player = await binaryPlayer();
    await player.read(url + ".raw?mode=" + mode, full, null, null, null, consume, split(full));
    assert.deepEqual(player.items().map(row => row.size), [full.length], mode);
  }
  const player = await binaryPlayer();
  for (const [i, data] of [completeFragments({ second: 4 }), completeFragments({ codec: "encv" }),
    completeFragments({ video: false }), full.subarray(0, -12), Buffer.concat([full, m.box("pssh")])].entries()) {
    await player.read(url + i + ".blob", data, null, null, null, reader, split(data));
  }
  const chunked = await binaryPlayer();
  await chunked.read(url + "whole.raw", full, null, null, { "content-length": "" }, reader, split(full));
  assert.equal(chunked.items()[0]?.url, url + "whole.raw");
  await player.read(url + "partial.raw", full.subarray(0, -4), null, null, { "content-length": "" }, reader);
  await player.read(url + "false.file", full, null, null, { "content-length": String(full.length - 1) }, reader);
  await player.read(url + "range.media", full, "bytes 0-" + (full.length - 1) + "/" + (full.length + 100), null, null, reader);
  assert.deepEqual(player.items(), []);
});

test("generic player suffixes still require verified video, and stream fragments stay hidden", async () => {
  const accepted = ["bin", "raw", "blob", "file", "srv", "asset", "media", "data"];
  const app = await binaryPlayer();
  for (const ext of [...accepted, "ts", "m4s", "key", "jpg"]) {
    const src = url + "." + ext;
    await app.read(src, file);
    await app.read(src + "?invalid", Buffer.alloc(file.length));
  }
  assert.deepEqual(app.items().map(row => row.url).sort(), accepted.map(ext => url + "." + ext).sort());
});

test("encoded player settings expose the exact signed video address through Check, never the envelope", async () => {
  const endpoint = "https://cdn.example.org/player/config";
  const group = { sources: [{ src: master, type: "application/vnd.apple.mpegurl" }], account: "never-share" };
  for (const [mime, body, method = "GET"] of [
    ["application/json", JSON.stringify({ playerConfig: JSON.stringify(group) })],
    ["application/json", JSON.stringify({ player: { sources: JSON.stringify(group.sources) } })],
    ["application/json", JSON.stringify(JSON.stringify({ videoPlayer: group }))],
    ["text/plain", ")]}',\n" + JSON.stringify({ data: { lessonPlayback: group } })],
    [octet, "for (;;);" + JSON.stringify({ request: { files: { progressive: group.sources } } })],
    ["text/plain", JSON.stringify({ playbackSources: group.sources }), "POST"],
    [octet, JSON.stringify({ player: { sourcesByQuality: { "720p": group.sources } } })],
    ["application/json", JSON.stringify({ playlistItems: [{ video_versions: [{ url: master }] }] })],
    ["application/json", JSON.stringify({ resource_type: "video", secure_url: master })],
    ["application/json", JSON.stringify({ type: "video", html: '<video controls><source src="' + master.replace("&", "&amp;") + '"></video>' })],
    ["application/json", JSON.stringify({ player: { src: "data:application/json;base64," + Buffer.from(JSON.stringify(group)).toString("base64") } })],
  ]) {
    const ui = await panel({ globals });
    const api = attach(ui, () => ({ type: mime, body }));
    assert.equal(await (await api.fetch(endpoint, { method })).text(), body);
    await sleep(15);
    const values = hints(ui);
    assert.deepEqual(values.map(i => i.url), [master], body);
    const requests = [];
    const bg = loadBackground({
      api: { "tabs.get": async () => tab, "tabs.sendMessage": async () => ({ page, hints: values }) },
      fetch: async src => { requests.push(src); return new Response("expired", { status: 403 }); },
    });
    const ask = msg => bg.context.handleMessage({ ...msg, tabId: tab.id }, {});
    const [hint] = (await ask({ type: "page-suggestions" })).items;
    assert.equal(hint.url, master);
    assert.deepEqual(requests, []);
    assert.equal((await ask({ type: "check-page-video", key: hint.key, page })).ok, false);
    assert.deepEqual(requests, [master]);
    assert.doesNotMatch(JSON.stringify([values, ui.messages]), /never-share|%7B|%5B/i);
  }
});

test("malformed and protected settings, unrelated APIs and unrecognized wrappers stay private", async () => {
  const ui = await panel({ globals });
  let body;
  const api = attach(ui, () => ({ type: "text/plain", body }));
  for (const [path, payload] of [
    ["/player/config", { playerConfig: '{"src":"' + master + '","private":"never-share"' }],
    ["/player/config", { player: { sources: JSON.stringify({ drm: true, src: master }) } }],
    ["/player/config", { player: { file: "%7B%22src%22:%22" + master } }],
    ["/player/config", { playerConfig: { key_systems: ["widevine"], sources: [master] } }],
    ["/player/config", { account: { playerConfig: { file: master } }, request: { url: master } }],
    ["/player/config", { resource_type: "image", secure_url: master }],
    ["/oembed", { type: "video", html: '<iframe src="' + master + '"></iframe>' }],
    ["/oembed", { type: "video", html: '<video data-drm="yes" src="' + master + '"></video>' }],
    ["/oembed", { type: "video", html: '<script>alert(1)</script><video src="' + master + '"></video>' }],
    ["/profile/video", { player: { file: master } }],
    ["/player/config", { data: "not a url.mp4", sourceConfig: "ignored.mp4" }],
    ["/player/config", { player: { src: "javascript:alert(1)" } }],
    ["/player/config", { player: { file: master }, padding: "x".repeat(262145) }],
  ]) {
    body = JSON.stringify(payload);
    assert.equal(await (await api.fetch("https://cdn.example.org" + path)).text(), body);
    await sleep(10);
    assert.deepEqual(hints(ui), [], path);
  }
  assert.deepEqual(ui.downloads(), []);
});

test("lazy players, typed objects and media links are scoped and ignore unrelated HTML and encrypted elements", async () => {
  const make = (name, attrs) => Object.assign(new Element(name), attrs);
  const players = [make("video", { "data-stream-url": master, "data-file": "/video.mp4", "data-source": "/extra.webm" }),
    make("video-js", { "data-sources": '[{"src":"/setup.mp4"}]' }),
    make("video", { "data-config": '{"sources":[{"src":"/setting.mp4"}]}' }),
    make("media-player", { "data-options": '{"sources":[{"src":"/options.mp4"}]}' }),
    make("video", { "data-file": "/protected.mp4", closest: () => ({}) })];
  const links = [make("embed", { type: "video/mp4", src: "/clip.php" }), make("object", { type: "video/webm", data: "/web" }),
    make("a", { type: "video/mp4", href: "/save.asset" }), make("link", { type: "video/mp4", href: "/alt.mp4" }),
    make("link", { type: "application/vnd.apple.mpegurl", href: "/stream" }),
    make("object", { type: "text/html", data: "/not.mp4" }), make("embed", { type: "image/png", src: "/cover.mp4" })];
  const ui = await panel({ globals });
  attach(ui, () => { throw Error("no fetch"); });
  const check = (items, targets) => {
    ui.document.querySelectorAll = selector => selector.startsWith("object[") ? items === links ? items : [] :
      selector.startsWith("video,") || selector.startsWith('script[type="application/json"') ? items === players ? items : [] : [];
    assert.deepEqual(hints(ui).map(h => h.url).sort(), targets.map(t => new URL(t, page).href).sort());
  };
  check(players, [master, "/video.mp4", "/extra.webm", "/setup.mp4", "/setting.mp4", "/options.mp4"]);
  check(links, ["/clip.php", "/web", "/save.asset", "/alt.mp4", "/stream"]);
  assert.deepEqual(ui.downloads(), []);
});

test("iframe messages must be genuine, same-origin, direct relatives and scoped to player sources", async () => {
  const ui = await panel({ globals });
  const win = ui.window, origin = new URL(page).origin;
  const frame = { parent: win, document: { baseURI: origin + "/embed/" } };
  win.parent = { document: { baseURI: origin + "/parent/" } };
  attach(ui, () => { throw Error("No requests"); });
  const message = (data, fields) => win.fire("message", win, { isTrusted: true, origin, source: frame, data, ...fields });
  const data = { type: "next", payload: { data: { getLesson: { videoPlayer: { sources: [{ file: "lesson.m3u8" }] } } } },
    auth: "never-share" };
  for (const fields of [{ isTrusted: false }, { source: win }, { source: null }, { source: { parent: {} } },
    { origin: "https://elsewhere.example" }, { origin: "null" }]) message(data, fields);
  message({ type: "chat", player: { file: other } });
  message({ type: "player", poster: other, tracking: { src: other } });
  message({ player: { drm: true, file: other } });
  message({ src: other });
  message(" ".repeat(262145) + JSON.stringify(data));
  assert.deepEqual(hints(ui), []);
  message(data);
  message({ event: "video:source", payload: { file: "event.mp4" } });
  message(JSON.stringify({ type: "playback", payload: { src: "parent.mp4" } }), { source: win.parent });
  assert.deepEqual(hints(ui).map(h => h.url), [origin + "/embed/lesson.m3u8", origin + "/embed/event.mp4", origin + "/parent/parent.mp4"]);
  assert.doesNotMatch(JSON.stringify(ui.messages), /never-share/);
  assert.deepEqual(ui.downloads(), []);
  win.fire("pagehide");
  assert.deepEqual(hints(ui), []);
});

test("Socket.IO accepts inbound player events and named namespaces without chat or binary packets", async () => {
  const ui = await panel({ globals });
  attach(ui, () => { throw Error("No requests"); });
  const socket = new ui.window.WebSocket("wss://cdn.example.org/socket.io/?EIO=4&token=never-share");
  const packet = JSON.stringify(["playback", { player: { sources: [master] } }]);
  const emit = data => socket.fire("message", socket, { data });
  for (const invalid of ["43" + packet, "451-" + packet, "42/chat,1" + packet, "42" + packet.replace("playback", "message"),
    "42" + packet.replace("playback", "auth"), packet, Buffer.from(packet), JSON.stringify({ player: { sources: [other] } }),
    '42["playback",{"drm":true,"file":"blocked.mp4"}]', '42["video",{},"also.mp4"]']) emit(invalid);
  assert.deepEqual(hints(ui), []);
  emit("42" + packet);
  emit('42/player,72["video:source",{"sources":[{"url":"/second.mp4"}]}]');
  emit('42["manifest","/master.mpd"]');
  socket.close();
  emit('42["video",{"url":"/late.mp4"}]');
  assert.deepEqual(hints(ui).map(h => h.url), [master, "https://cdn.example.org/second.mp4", "https://cdn.example.org/master.mpd"]);
  assert.deepEqual(ui.downloads(), []);
  assert.doesNotMatch(JSON.stringify(ui.messages), /never-share/);
});

test("Cache and CacheStorage expose named same-origin hits as manual suggestions without additional lookups", async () => {
  const ui = await panel({ globals });
  const origin = new URL(page).origin, calls = [];
  let last;
  function request(target, multiple) {
    calls.push(target);
    if (!target) return Promise.resolve([]);
    if (target.includes("miss")) return Promise.resolve(undefined);
    const manifest = target.endsWith(".m3u8");
    const protectedBody = target.includes("protected") ? '#EXT-X-KEY:METHOD=SAMPLE-AES,URI="key"\n' : "";
    const body = manifest ? "#EXTM3U\n" + protectedBody + "#EXT-X-TARGETDURATION:6\n#EXTINF:6,\npart.ts\n#EXT-X-ENDLIST" :
      JSON.stringify({ player: { sources: [target + ".mp4"] }, token: "never-share" });
    const response = new Response(body, { headers: { "content-type": manifest ? "application/vnd.apple.mpegurl" : "application/json" } });
    if (!target.includes("synthetic")) Object.defineProperty(response, "url", { value: new URL(target, page).href });
    last = Promise.resolve(multiple ? [response] : response);
    return last;
  }
  ui.window.Cache = class { match(k) { return request(k); } matchAll(k) { return request(k, true); } };
  ui.window.CacheStorage = class { match(k) { return request(k); } };
  const cache = new ui.window.Cache(), storage = new ui.window.CacheStorage();
  attach(ui, () => { throw Error("No requests"); });
  for (const [api, target] of [[cache, "/player/a"], [storage, "/player/b"], [cache, "/local.m3u8"],
    [cache, "/player/synthetic"], [cache, "/protected.m3u8"], [cache, "/profile/video"], [cache, "/account/unrelated"],
    [cache, "https://external.example/player/a"]]) {
    const promise = api.match(target);
    assert.equal(promise, last);
    const result = await promise;
    assert.equal(result.bodyUsed, false);
    assert.ok((await result.text()).length > 10);
    await settle();
  }
  assert.deepEqual(await cache.matchAll(), []);
  assert.equal(await cache.match("/player/miss"), undefined);
  const [entry] = await cache.matchAll("/player/c");
  assert.ok((await entry.text()).includes("never-share"));
  await sleep(30);
  assert.equal(calls.length, 11);
  assert.deepEqual(hints(ui).map(h => h.url).sort(),
    ["/player/a.mp4", "/player/b.mp4", "/local.m3u8", "/player/synthetic.mp4", "/player/c.mp4"].map(p => origin + p).sort());
  assert.deepEqual(ui.downloads(), []);
  assert.doesNotMatch(JSON.stringify(ui.messages), /never-share|local\.m3u8/);
});

test("RSS, Media RSS, Atom and ASX only offer video entries without treating feed documents as downloads", async () => {
  const ui = await panel({ globals });
  const root = "https://cdn.example.org/shows/";
  let reply;
  const api = attach(ui, () => reply);
  const rss = '<rss xmlns:m="http://search.yahoo.com/mrss/"><channel><item><enclosure type="video/mp4" url="first.mp4?x=1&amp;z=2"/>' +
    '<m:group xml:base="../film/"><m:content medium="video" url="second.mp4"/><m:content medium="audio" url="ignored.mp4"/></m:group>' +
    '<m:thumbnail url="cover.mp4"/><m:content xmlns:m="https://wrong.example/" url="ignored.mp4"/>' +
    '<enclosure type="audio/mp4" url="ignored.mp4"/>' +
    '<description><![CDATA[<enclosure url="ignored.mp4"/>]]></description></item></channel></rss>';
  const atom = '<feed xmlns="http://www.w3.org/2005/Atom"><entry><link rel="alternate" href="other.mp4"/>' +
    '<link rel="enclosure" type="video/webm" href="movie.blob"/></entry></feed>';
  const asx = '<ASX version="3.0"><BASE HREF="catalog/"/><ENTRY><REF HREF="lesson.wmv"/></ENTRY><ENTRYREF HREF="ignored.mp4"/></ASX>';
  for (const [type, body] of [["application/rss+xml", rss], ["application/atom+xml", atom], ["video/x-ms-asf", asx],
    ["text/xml", '<!DOCTYPE rss [<!ENTITY name "bad">]>' + rss.replace("first", "bad")],
    ["application/xml", rss.replace("<channel>", "<channel><DRM/>").replace("first", "unsafe")],
    ["application/xml", atom.replace("www.w3.org", "fake.example").replace("movie", "fake")]]) {
    reply = { type, body };
    assert.equal(await (await api.fetch(root + "index.xml")).text(), body);
    await sleep(15);
  }
  const doc = api.xhr;
  doc.open("GET", root + "video.atom");
  doc.responseType = "document";
  doc.finish({ documentElement: { localName: "feed", outerHTML: atom.replace("movie.blob", "video.webm") } }, "application/atom+xml");
  assert.deepEqual(hints(ui).map(h => h.url).sort(), [root + "first.mp4?x=1&z=2", "https://cdn.example.org/film/second.mp4",
    root + "movie.blob", root + "catalog/lesson.wmv", root + "video.webm"].sort());
  assert.deepEqual(ui.downloads(), []);
  assert.equal(ui.reports().length, 0);
});

test("inline DASH preserves the selected mix from Show media through Check and download for opaque endpoints", async () => {
  const video = "https://cdn.example.org/play/123?sig=a%2Bb&seq=4";
  const audio = (path, role, rate, lang = "en") => '<AdaptationSet mimeType="audio/mp4" lang="' + lang + '">' +
    '<Role value="' + role + '"/><Representation codecs="mp4a.40.2" bandwidth="' + rate + '"><BaseURL>' +
    path + '.php?seq=4&amp;lang=' + lang + '</BaseURL></Representation></AdaptationSet>';
  const xml = '<MPD><BaseURL>https://cdn.example.org/tracks/</BaseURL><Period><AdaptationSet mimeType="video/mp4">' +
    '<Representation><BaseURL><![CDATA[' + video + ']]></BaseURL></Representation></AdaptationSet>' +
    audio("director", "commentary", 192000) + audio("main", "main", 128000) + audio("ad", "description", 256000) +
    audio("dub", "dub", 320000, "fr") + "</Period></MPD>";
  const ui = await panel({ globals });
  const api = attach(ui, () => ({ type: "application/json", body: JSON.stringify({ player: { dash: xml } }) }));
  await (await api.fetch("https://cdn.example.org/player/config")).text();
  await sleep(25);
  const suggestions = hints(ui);
  assert.equal(suggestions[0].url, video);
  assert.equal(suggestions[0].audio, "https://cdn.example.org/tracks/main.php?seq=4&lang=en");
  const body = track => Buffer.concat([m.ftyp(), m.box("moov", track), m.box("mdat", Buffer.alloc(400000))]);
  const picture = body(m.videoTrack()), sound = body(m.audioTrack());
  for (const [wish, choice] of [["en", "main"], ["en:commentary", "director"], ["en:description", "ad"], ["fr", "dub"]]) {
    const requests = [], sent = [];
    const bg = loadBackground({ api: {
      "tabs.get": async () => tab,
      "tabs.sendMessage": async () => ({ page, hints: suggestions }),
      "runtime.sendNativeMessage": async (_, req) => {
        if (req.action === "download") sent.push(req);
        return { status: "ok", extension_build: 2026122502, audio_languages: ["en"],
          site_presets: { [new URL(page).hostname]: { languages: wish } } };
      },
    }, fetch: async (src, opts) => {
      requests.push(src);
      assert.equal(opts.credentials, "omit");
      assert.equal(opts.redirect, "error");
      const data = src === video ? picture : sound;
      return new Response(data, { headers: { "content-type": octet, "content-length": String(data.length) } });
    } });
    const ask = data => bg.context.handleMessage({ ...data, tabId: tab.id }, {});
    const [hint] = (await ask({ type: "page-suggestions" })).items;
    const selected = "https://cdn.example.org/tracks/" + choice + ".php?seq=4&lang=" + wish.split(":")[0];
    assert.equal(hint?.audio, selected);
    assert.deepEqual(requests, []);
    assert.equal((await ask({ type: "check-page-video", key: hint.key, page })).ok, true);
    assert.deepEqual(requests, [video, selected]);
    const [row] = bg.context.visibleItems(tab.id);
    assert.equal(row.size, picture.length + sound.length);
    await bg.context.downloadMedia(tab.id, row.key);
    assert.equal(sent[0]?.url, video);
    assert.equal(sent[0]?.audio_url, selected);
    assert.equal(sent[0]?.media.estimate, row.size);
  }
});

test("inline DASH honors extensionless Location links and rejects untyped, protected and fragment addresses", async () => {
  const ui = await panel({ globals });
  let xml;
  const api = attach(ui, () => ({ type: "application/json", body: JSON.stringify({ player: { dash: xml } }) }));
  const wrap = path => '<MPD><Period><AdaptationSet mimeType="video/mp4"><Representation height="720"><BaseURL>' +
    path + '</BaseURL></Representation></AdaptationSet></Period></MPD>';
  for (xml of [wrap("/part.m4s"), wrap("/video").replace('mimeType="video/mp4"', 'contentType="video"'),
    wrap("/secret.php").replace("<Period>", "<Period><ContentProtection/>"), wrap("/cover.jpg"),
    wrap("https://name:pass@cdn.example.org/play"), wrap("<![CDATA[<x>]]>"),
    wrap("/video.bin").replace("<Period>", "<Location><![CDATA[/playback?type=mpd&n=2]]></Location><Period>")]) {
    await (await api.fetch("https://cdn.example.org/player/list")).text();
    await sleep(12);
  }
  assert.deepEqual(hints(ui).map(h => [h.url, h.kind]), [["https://cdn.example.org/playback?type=mpd&n=2", "dash"]]);
});

test("delayed fetch, XHR and streamed bodies cannot bring back a previous lesson across A to B to A", async () => {
  for (const mode of ["headers", "body", "xhr", "pagehide", "reverse"]) {
    const ui = await panel({ globals });
    const location = new URL(page);
    const data = name => ({ player: { file: "/" + name + ".mp4" } });
    const reply = name => ({ type: "application/json", body: JSON.stringify(data(name)) });
    let resolve, first = true;
    const api = attach(ui, () => {
      if (!first) return reply("current");
      first = false;
      if (mode !== "body") return new Promise(done => { resolve = () => done(reply("old")); });
      const body = new ReadableStream({ start(writer) {
        resolve = () => { writer.enqueue(new TextEncoder().encode(reply("old").body)); writer.close(); };
      } });
      return { type: "application/json", headers: { "content-length": "" }, body };
    }, location);
    const request = url + "/player";
    let original;
    if (mode === "xhr") {
      first = false;
      api.xhr.open("GET", request);
      resolve = () => api.xhr.finish(data("old"));
    } else {
      original = api.fetch(request).then(r => r.text());
      await settle();
    }
    if (mode === "pagehide") ui.window.fire("pagehide");
    else if (mode !== "reverse") {
      location.pathname = "/lesson/next";
      assert.deepEqual(hints(ui), []);
      location.href = page;
    }
    await (await api.fetch(request)).text();
    await sleep(20);
    resolve();
    if (original) assert.equal(await original, reply("old").body);
    await sleep(20);
    assert.deepEqual(hints(ui).map(i => i.url), ["https://cdn.example.org/current.mp4"], mode);
  }
});

test("the toolbar can see more than eight named sources without mixing metadata or making requests", async () => {
  const ui = await panel({ globals });
  const sources = Array.from({ length: 24 }, (_, i) => ({ src: "/lesson-" + i + ".mp4", title: "Lesson " + i,
    height: i % 2 ? 1080 : 720, poster: "https://images.example.org/poster.jpg?secret=private" }));
  const api = attach(ui, () => ({ type: "application/json", body: JSON.stringify({ player: { sources } }) }));
  await (await api.fetch(url + "/settings/player")).text();
  await sleep(20);
  const list = hints(ui);
  assert.equal(list.length, 24);
  const bg = loadBackground({ api: { "tabs.get": async () => tab, "tabs.sendMessage": async () => ({ page, hints: list }) } });
  const suggestions = await bg.context.pageSuggestions(tab.id);
  assert.deepEqual(plain(suggestions.map(t => [t.title, t.height])), sources.map(s => [s.title, s.height]));
  assert.doesNotMatch(JSON.stringify(suggestions), /secret|private/);
  assert.deepEqual(ui.downloads(), []);
});

test("inline HLS retains language preferences, rechecks manual changes and rejects tampered or expired choices", async () => {
  const ui = await panel({ globals });
  const manifest = '#EXTM3U\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="g",NAME="English",LANGUAGE="en",DEFAULT=YES,URI="en.m3u8"\n' +
    '#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="g",NAME="Tamil AD",LANGUAGE="ta",CHARACTERISTICS="public.accessibility.describes-video",URI="ad.m3u8"\n' +
    '#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="g",NAME="Tamil",LANGUAGE="ta",URI="ta.m3u8"\n' +
    '#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="g",NAME="French",LANGUAGE="fr"\n' +
    '#EXT-X-STREAM-INF:RESOLUTION=1280x720,AUDIO="g",BANDWIDTH=2000000\nvideo.m3u8\n';
  const api = attach(ui, () => ({ type: "application/json", body: JSON.stringify({ player: { hls: manifest } }) }));
  await (await api.fetch("https://cdn.example.org/player/config")).text();
  await sleep(20);
  const list = hints(ui), reads = [], sent = [];
  const bg = loadBackground({ api: {
    "tabs.get": async () => tab, "tabs.sendMessage": async () => ({ page, hints: list }),
    "runtime.sendNativeMessage": async (_, req) => {
      if (req.action === "download") sent.push(req);
      return { status: "ok", extension_build: 2026122502, audio_languages: ["en"],
        site_presets: { [new URL(page).hostname]: { languages: "ta" } } };
    },
  }, fetch: async (src, opts) => {
    reads.push(new URL(src).pathname.split("/").pop());
    assert.equal(opts.credentials, "omit");
    const body = "#EXTM3U\n#EXT-X-TARGETDURATION:5\n#EXTINF:5,\npart.ts\n#EXT-X-ENDLIST\n";
    return new Response(body, { status: 206, headers: { "content-length": String(body.length),
      "content-range": "bytes 0-" + (body.length - 1) + "/" + body.length, "content-type": "application/vnd.apple.mpegurl" } });
  } });
  const ask = msg => bg.context.handleMessage({ ...msg, tabId: tab.id }, {});
  const suggest = async () => (await ask({ type: "page-suggestions" })).items[0];
  const hint = await suggest();
  assert.equal(hint.height, 720);
  assert.equal(hint.audio, "https://cdn.example.org/player/ta.m3u8");
  assert.equal(hint.tracks.find(t => t.selected).label, "Tamil");
  const check = audioId => ask({ type: "check-page-video", page, key: hint.key, audioId });
  assert.equal((await check("https://malicious.example/a")).ok, false);
  assert.deepEqual(reads, []);
  for (const [label, file] of [["", "ta.m3u8"], ["English", "en.m3u8"], ["French", ""]]) {
    const reply = await check(hint.tracks.find(t => t.label === label)?.id);
    assert.ok(reply.ok, reply.error);
    const [row] = bg.context.visibleItems(tab.id);
    assert.ok((await bg.context.downloadMedia(tab.id, row.key)).ok);
    assert.equal(sent.at(-1).audio_url, file ? "https://cdn.example.org/player/" + file : "");
    assert.equal((await suggest()).tracks.find(t => t.checked).label, label || "Tamil");
  }
  assert.deepEqual(reads, ["video.m3u8", "ta.m3u8", "video.m3u8", "en.m3u8", "video.m3u8"]);
  list[0].audioChoices[1].url += "?renewed";
  assert.equal((await check("inline-1")).ok, false);
  assert.equal(reads.length, 5);
});

test("a fresh source outranks a full static list and numeric revisions retire their old links", async () => {
  const list = Array.from({ length: 32 }, (_, i) => ({ "@type": "VideoObject", contentUrl: "/catalog/" + i + ".mp4" }));
  const ui = await panel({ globals, metadata: [Object.assign(new Element("script"), {
    type: "application/ld+json", textContent: JSON.stringify(list),
  })] });
  let revision = 0;
  const api = attach(ui, () => ({ type: "application/json", body: JSON.stringify({ player: { src: "/play/current.mp4?revision=" + ++revision } }) }));
  assert.equal(hints(ui).length, 32);
  for (let i = 0; i < 10; i++) {
    await (await api.fetch("https://cdn.example.org/player")).text();
    await sleep(10);
  }
  const results = hints(ui);
  assert.equal(results.length, 32);
  assert.equal(results[0].url, "https://cdn.example.org/play/current.mp4?revision=10");
  assert.equal(results.filter(h => h.url.includes("revision=")).length, 1);
});
