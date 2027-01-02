"use strict";
const test = require("node:test");
const assert = require("node:assert/strict");
const path = require("node:path");
const fs = require("node:fs");
const vm = require("node:vm");
const { loadBackground, plain, sleep } = require("./harness");
const { Element, Video, dir, player, panel, page, master, other, item } = require("./panel");
const media = require("./media");

const tab = { id: 7, url: page, title: "Lesson" };
const sender = { tab, frameId: 0, url: page, documentId: "sampler" };
const hlsMime = "application/vnd.apple.mpegurl";
const hls = '#EXTM3U\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="lang",DEFAULT=YES,URI="audio/en.m3u8"\n' +
  '#EXT-X-STREAM-INF:BANDWIDTH=500000,RESOLUTION=640x360,AUDIO="lang"\n360p.m3u8\n' +
  '#EXT-X-STREAM-INF:BANDWIDTH=1500000,RESOLUTION=1280x720,AUDIO="lang"\n720p.m3u8\n';
const dash = '<?xml version="1.0"?>\n<MPD mediaPresentationDuration="PT90S"><Period>' +
  '<AdaptationSet mimeType="video/mp4"><Representation height="720" bandwidth="900000"/>' +
  '<Representation height="360" bandwidth="300000"/></AdaptationSet></Period></MPD>';
const file = "https://media.example.org/film.mp4";
const loaded = (name, mime = hlsMime) => ({ name, initiatorType: "fetch", responseStatus: 200, contentType: mime });
const settled = () => new Promise(r => setImmediate(r));

function setup({ fetch, api = {} } = {}) {
  const downloads = [], reads = [];
  const bg = loadBackground({
    fetch: (url, opts) => {
      reads.push(url);
      return fetch ? fetch(url, opts) : Promise.resolve(new Response("Gone", { status: 403 }));
    },
    api: {
      "tabs.get": async () => tab,
      "runtime.sendNativeMessage": async (_, msg) => {
        if (msg.action === "download") downloads.push(msg);
        return { status: "ok" };
      },
      ...api,
    },
  });
  const fire = (event, data) => bg.listeners["webRequest." + event].forEach(f => f(data));
  function headers(url, mime = hlsMime, options) {
    const data = { type: "xmlhttprequest", tabId: tab.id, frameId: 0, documentId: sender.documentId, requestId: "sample",
      method: "GET", url, documentUrl: page, statusCode: 200, responseHeaders: [{ name: "Content-Type", value: mime }], ...options };
    fire("onHeadersReceived", data);
    return data;
  }
  return { bg, fire, headers, downloads, reads, rows: () => plain(bg.context.visibleItems(tab.id)),
    handle: (msg, from = sender) => bg.context.handleMessage(msg, from) };
}

test("closed player roots work with both extension accessors, including nested mounts and right-click", async () => {
  for (const firefox of [false, true]) {
    const p = player();
    const container = new Element("div"), outer = container.attachShadow();
    outer.append(p.host);
    const roots = new Map([[container, outer], [p.host, p.root]]);
    for (const [el, root] of roots) {
      el.shadowRoot = null;
      if (firefox) el.openOrClosedShadowRoot = root;
    }
    const dom = firefox ? undefined : { openOrClosedShadowRoot: el => roots.get(el) || null };
    const ui = await panel({ items: [item(master), item(other)], dom });
    ui.mount(container);
    p.root.fire("play", p.video);
    ui.hover();
    assert.equal(ui.visible(), true);
    assert.equal(p.root.listeners.play.length, 1);
    p.root.fire("contextmenu", p.video, { composedPath: () => [p.video, p.root] });
    ui.receive({ type: "klippo-player-download" }, {}, () => {});
    assert.deepEqual(ui.downloads(), [master]);
  }
});

test("an inaccessible root cannot break a neighboring player or expose browser controls", async () => {
  const tried = [];
  const dom = { openOrClosedShadowRoot(el) { tried.push(el.localName); throw Error("unavailable"); } };
  const hidden = player();
  hidden.host.shadowRoot = null;
  const ui = await panel({ players: [hidden, player(other), { host: new Element("input") }], dom, items: [item(other)] });
  assert.equal(ui.visible(), true);
  assert.ok(tried.includes("hls-video") && !tried.includes("input") && !tried.includes("video"));
});

test("a worker MediaSourceHandle selects the declared playlist without inheriting arbitrary direct files", async () => {
  class MediaSourceHandle {}
  const p = player();
  Object.assign(p.video, { currentSrc: "", srcObject: new MediaSourceHandle() });
  const ui = await panel({ players: [p], globals: { MediaSourceHandle }, items: [item(other), item(master)] });
  ui.main.fire("click");
  assert.deepEqual(ui.downloads(), [master]);
  const v = Object.assign(new Video({}), { currentSrc: "", srcObject: new MediaSourceHandle() });
  const bare = await panel({ videos: [v], globals: { MediaSourceHandle }, resources: [loaded(master)] });
  assert.deepEqual(bare.reports(), [master]);
  const direct = await panel({ videos: [v], globals: { MediaSourceHandle }, items: [{ key: file, url: file, kind: "file" }] });
  assert.equal(direct.visible(), false);
});

test("a camera, unknown object or encrypted worker cannot inherit a download", async () => {
  class MediaStream {}
  class MediaSourceHandle {}
  for (const srcObject of [new MediaStream(), new MediaSourceHandle(), {}, { [Symbol.toStringTag]: "MediaSourceHandle" }]) {
    const p = player();
    Object.assign(p.video, { srcObject, currentSrc: "", mediaKeys: srcObject instanceof MediaSourceHandle ? {} : null });
    const ui = await panel({ players: [p], globals: { MediaStream, MediaSourceHandle }, items: [item(master)] });
    ui.hover();
    ui.main.fire("click");
    assert.deepEqual(ui.downloads(), []);
    assert.equal(ui.visible(), false);
  }
});

function watch() {
  let push, active = 0;
  class PerformanceObserver {
    constructor(fn) { push = entries => fn({ getEntries: () => entries }); }
    observe(opts) { assert.equal(opts.type, "resource"); active++; }
    disconnect() { active--; }
  }
  return { globals: { PerformanceObserver }, push: (...entries) => push(entries), active: () => active };
}

test("the resource observer discovers a late preload without another play and clears on pagehide", async () => {
  const observer = watch();
  const ui = await panel({ videos: [new Video({})], globals: observer.globals });
  assert.deepEqual(ui.reports(), []);
  observer.push({ ...loaded(master), initiatorType: "link" });
  ui.tick();
  assert.deepEqual(ui.reports(), [master]);
  observer.push(loaded(master));
  ui.tick();
  assert.deepEqual(ui.reports(), [master]);
  ui.window.fire("pagehide");
  assert.equal(observer.active(), 0);
  ui.window.fire("pageshow", ui.window, { persisted: true });
  assert.equal(observer.active(), 1);
  observer.push(loaded(other));
  ui.tick();
  assert.deepEqual(ui.reports(), [master, other]);
});

test("unrelated traffic cannot crowd out an early playlist, and errors or ambiguity do not start probes", async () => {
  const noise = Array.from({ length: 300 }, (_, i) => ({ name: "https://images.example.org/" + i, initiatorType: "img" }));
  const early = await panel({ videos: [new Video({})], resources: [loaded(master), ...noise] });
  assert.deepEqual(early.reports(), [master]);
  for (const entries of [[loaded(master), loaded(other)], [loaded(master), { ...loaded(master), responseStatus: 403 }],
    [loaded(master, "text/html")], [{ ...loaded(master), initiatorType: "script" }]]) {
    const observer = watch();
    const ui = await panel({ videos: [new Video({})], globals: observer.globals });
    observer.push(...entries);
    ui.tick();
    assert.deepEqual(ui.reports(), []);
  }
});

// Execute the page script against real Response/ReadableStream objects and
// a small XHR stand-in. All transport and native messages stay local.
const mainCode = fs.readFileSync(path.join(dir, "playlist_main.js"), "utf8");
function pageWorld(fetch, receive = () => {}) {
  class Request extends Element {
    constructor() { super("xhr"); this.responseType = ""; }
    open(method, url) { this.responseURL = url; this.method = method; }
    getResponseHeader(field) { return field === "content-type" ? this.mime : ""; }
    finish(response, mime = hlsMime, status = 200) {
      Object.assign(this, { response, mime, status });
      for (const fn of this.listeners.load || []) fn.call(this);
    }
  }
  class CustomEvent {
    constructor(type, options) { this.type = type; this.detail = options.detail; }
  }
  const events = [];
  const window = { fetch, dispatchEvent(e) { events.push(JSON.parse(e.detail)); receive(e); } };
  vm.runInNewContext(mainCode, { CustomEvent, window, location: new URL(page), document: { baseURI: page }, URL,
    TextDecoder, setTimeout, clearTimeout, XMLHttpRequest: Request });
  return { window, events, xhr: new Request() };
}
function response(url, body, type = hlsMime, extra = {}) {
  const resp = new Response(body, { headers: { "Content-Type": type, ...extra } });
  Object.defineProperty(resp, "url", { value: url });
  return resp;
}
function connect(ui) {
  return e => ui.window.fire(e.type, ui.window, { detail: e.detail });
}

test("the original fetch response survives intact and gives two qualities even when a second GET would be forbidden", async () => {
  const { headers, fire, handle, rows, reads, downloads, bg } = setup();
  const p = player();
  const ui = await panel({ players: [p], handle });
  const reply = response(master, hls);
  const native = Promise.resolve(reply);
  const main = pageWorld(() => native, connect(ui));
  const data = headers(master);
  await settled();
  assert.deepEqual(reads, []);
  const output = main.window.fetch(master);
  assert.equal(output, native);
  assert.equal(await (await output).text(), hls);
  fire("onCompleted", data);
  for (let n = 0; n < 20 && rows().length !== 2; n++) await sleep(10);
  assert.equal(rows().length, 2);
  assert.equal(bg.get("pendingPlaylists.size"), 0);
  assert.ok(rows().every(r => r.masterUrl === master));
  ui.update(rows());
  ui.main.fire("click");
  ui.rows()[0].fire("click");
  await settled();
  assert.equal(downloads.length, 1);
  assert.equal(downloads[0].url, new URL("720p.m3u8", master).href);
  assert.equal(downloads[0].audio_url, new URL("audio/en.m3u8", master).href);
  assert.deepEqual(reads, []);
  assert.ok(!JSON.stringify(plain(bg.get("media.get(7)"))).includes("#EXTM3U"));
});

test("an XHR player with an unnamed endpoint is recognized by HLS or DASH content even under generic headers", async () => {
  for (const [body, type, kind, array] of [[hls, "text/plain", "hls", false], [dash, "application/xml", "dash", true],
    [hls, "application/octet-stream", "hls", true]]) {
    const { handle, rows, reads } = setup();
    const url = "https://cdn.example.org/flavor?id=42";
    const ui = await panel({ videos: [new Video({})], handle, resources: [{ ...loaded(url, type), initiatorType: "xmlhttprequest" }] });
    const { xhr } = pageWorld(undefined, connect(ui));
    xhr.open("GET", url);
    xhr.responseType = array ? "arraybuffer" : "";
    xhr.finish(array ? new TextEncoder().encode(body).buffer : body, type);
    await settled();
    assert.equal(rows().length, 2);
    assert.ok(rows().every(i => i.kind === kind && i.masterUrl === url));
    ui.update(rows());
    ui.hover();
    assert.ok(ui.visible());
    assert.deepEqual(reads, []);
  }
});

test("a redirect keeps the declared address for the bar and the final base for quality and audio links", async () => {
  const final = "https://edge.example.net/course/playlist.m3u8?ticket=media";
  const { headers, handle, rows, reads } = setup();
  headers(final);
  const ui = await panel({ players: [player()], handle });
  await settled();
  await handle({ type: "player-playlist", url: final, request: master, observed: true, text: hls });
  const result = rows().filter(row => row.masterUrl === final);
  assert.equal(result.length, 2);
  assert.ok(result.every(r => r.requestUrl === master));
  assert.equal(result[0].url, new URL("720p.m3u8", final).href);
  ui.update(result);
  ui.hover();
  assert.ok(ui.visible());
  assert.deepEqual(reads, []);
});

test("a missing page response falls back once, and navigation cancels a pending replay", async () => {
  const { bg, fire, headers, rows, reads } = setup({ fetch: async () => response(master, hls) });
  const data = headers(master);
  await settled();
  fire("onCompleted", data);
  await sleep(730);
  assert.deepEqual(reads, [master]);
  assert.equal(rows().length, 2);
  const next = headers(other, hlsMime, { requestId: "second" });
  await settled();
  fire("onCompleted", next);
  bg.context.clearTab(tab.id);
  assert.equal(bg.get("pendingPlaylists.size"), 0);
  assert.deepEqual(reads, [master]);
});

test("untrusted events cannot supply a different frame, invent a source or initiate a download", async () => {
  const { bg, headers, handle, rows, reads, downloads } = setup();
  const msg = { type: "player-playlist", url: master, request: master, text: hls };
  assert.equal((await handle(msg)).ok, false);
  headers(master);
  await settled();
  for (const from of [ {}, { ...sender, frameId: 1 }, { ...sender, documentId: "different" } ]) {
    assert.equal((await handle(msg, from)).ok, false);
  }
  for (const text of ["<html>Sign in</html>", "#EXTM3U\nhttps://fake.invalid/movie.mp4", "x".repeat(524289)]) {
    assert.equal((await handle({ ...msg, text })).ok, false);
  }
  assert.equal(rows().length, 1);
  assert.deepEqual(reads, []);
  assert.deepEqual(downloads, []);
  bg.context.clearTab(tab.id);
});

test("page reader ignores private forms, failures, HTML, unrelated data and enormous responses", async () => {
  const cases = [
    ["POST", master, hls, hlsMime, 200], ["GET", master, hls, hlsMime, 403],
    ["GET", master, hls, "text/html", 200], ["GET", master, hls, "application/json", 200],
    ["GET", master, "plain data", "text/plain", 200], ["GET", "https://media.example.org/seg.m4s", hls, hlsMime, 200],
    ["GET", master, hls + "a".repeat(524289), hlsMime, 200],
  ];
  const { xhr, events } = pageWorld();
  for (const [method, url, data, type, status] of cases) {
    xhr.open(method, url);
    xhr.finish(data, type, status);
  }
  assert.equal(events.length, 0);
  const resp = response(master, hls, hlsMime, { "Content-Length": "999999999" });
  let clones = 0;
  resp.clone = () => { clones++; throw Error("oversized"); };
  const main = pageWorld(() => Promise.resolve(resp));
  assert.equal(await (await main.window.fetch(master)).text(), hls);
  assert.equal(clones, 0);
});

test("HLS key addresses and DASH license data stay out of the bridge and protected streams remain disabled", async () => {
  const sample = hls.replace("#EXTM3U", '#EXTM3U\n#EXT-X-SESSION-KEY:METHOD=SAMPLE-AES,URI="private-license"');
  const xml = dash.replace("<Period>", "<Period><ContentProtection><pssh>private-license</pssh></ContentProtection>");
  for (const [text, kind] of [[sample, "hls"], [xml, "dash"]]) {
    const { handle, rows, reads } = setup();
    const url = "https://cdn.example.org/playlist?id=7";
    const ui = await panel({ handle, resources: [loaded(url, "text/plain")] });
    const { xhr, events } = pageWorld(undefined, connect(ui));
    xhr.open("GET", url);
    xhr.finish(text, "text/plain");
    await settled();
    assert.equal(events.length, 1);
    assert.ok(!events[0].text.includes("private-license"));
    assert.ok(rows().length && rows().every(row => row.kind === kind && row.disabled));
    assert.deepEqual(reads, []);
  }
});

test(".m3u, encoded MPEGURL type and format=hls need a real HLS document before they are offered", async () => {
  for (const suffix of [".m3u", "?mime=application%2Fvnd.apple.mpegurl", "?format=hls"]) {
    for (const good of [true, false]) {
      const url = "https://cdn.example.org/show" + suffix;
      const { bg, rows } = setup({ fetch: async () => response(url, good ? hls : "#EXTM3U\n#EXTINF:1,Radio\nradio.mp3", "text/plain") });
      const stream = bg.context.classify({ type: "media", statusCode: 200, tabId: tab.id, url, responseHeaders: [] });
      assert.equal(stream.kind, "hls");
      await bg.context.addMedia(tab.id, stream);
      assert.equal(rows().length, 0);
      await settled();
      assert.equal(rows().length, good ? 2 : 0);
      if (!good) assert.equal((await bg.context.downloadMedia(tab.id, url)).ok, false);
    }
  }
});

function meta(property, content) {
  return Object.assign(new Element("meta"), { property, content });
}
const jsonLD = data => Object.assign(new Element("script"), { textContent: typeof data === "string" ? data : JSON.stringify(data) });
const videoObject = contentUrl => ({ "@type": "VideoObject", contentUrl });
const metadata = [
  meta("og:video:secure_url", master), meta("og:video:type", hlsMime),
  meta("twitter:player:stream", file), meta("og:video", "https://ads.example.org/redirect"), meta("og:video:type", "text/html"),
  jsonLD("malformed"), jsonLD({ "@graph": [{ itemListElement: [{ item: videoObject(file) }, videoObject("/v/lesson.mpd")] }] }),
];
function readHints(ui) {
  let result;
  ui.receive({ type: "klippo-page-videos" }, {}, value => { result = plain(value); });
  return result;
}

test("metadata discovery before playback is local, deduplicated and limited to plausible video URLs", async () => {
  const ui = await panel({ metadata: [...metadata,
    jsonLD({ "@type": ["Thing", "VideoObject"], contentUrl: "https://example.org/stream", encodingFormat: "video/mp4" }),
    jsonLD(videoObject("https://cdn.example.org/part.ts")), jsonLD(videoObject("https://user:secret@example.org/video.mp4")),
    jsonLD(videoObject("blob:https://media.example.org/private")), jsonLD(videoObject("data:video/mp4,inline")),
    jsonLD({ "@type": "VideoObject", embedUrl: "https://example.org/watch" })] });
  assert.deepEqual(readHints(ui).hints.map(h => h.url), [master, file, "https://lessons.example.org/v/lesson.mpd", "https://example.org/stream"]);
  assert.deepEqual(ui.reports(), []);
  assert.deepEqual(ui.downloads(), []);
  const many = await panel({ metadata: [jsonLD(Array.from({ length: 100 }, (_, i) => videoObject("/" + i + ".webm")))] });
  assert.equal(readHints(many).hints.length, 32);
  for (const options of [{ videos: [Object.assign(new Video({}), { mediaKeys: {} })] }, { config: { exceptions: ["lessons.example.org"] } }]) {
    assert.deepEqual(readHints(await panel({ metadata, ...options })).hints, []);
  }
});

test("only the toolbar can check a current page suggestion, with a single credential-free request", async () => {
  const ui = await panel({ metadata });
  const { handle, rows, reads, downloads } = setup({
    api: { "tabs.sendMessage": async (_, message) => message.type === "klippo-page-videos" ? readHints(ui) : null },
    fetch: async (url, options) => {
      assert.equal(options.credentials, "omit");
      assert.equal(options.redirect, "error");
      assert.equal(options.referrerPolicy, "no-referrer");
      return response(url, hls);
    },
  });
  const request = { type: "page-suggestions", tabId: tab.id };
  assert.equal((await handle(request)).items.length, 0);
  const hints = (await handle(request, {})).items;
  assert.equal(hints.length, 3);
  assert.deepEqual(reads, []);
  assert.deepEqual(rows(), []);
  const check = { type: "check-page-video", tabId: tab.id, key: hints[0].key, page };
  assert.equal((await handle(check)).ok, false);
  assert.equal((await handle({ ...check, key: "page:https://example.org/other.mp4" }, {})).ok, false);
  assert.equal((await handle({ ...check, page: "https://other.example/" }, {})).ok, false);
  assert.deepEqual(reads, []);
  assert.equal((await handle(check, {})).ok, true);
  assert.equal((await handle(check, {})).ok, true);
  assert.deepEqual(reads, [master]);
  assert.equal(rows().length, 2);
  assert.deepEqual(downloads, []);
});

test("page checks reject expired links, sign-in responses, non-media files and stale navigation", async () => {
  const ui = await panel({ metadata });
  const fileBody = Buffer.concat([media.ftyp(), media.box("moov", media.mvhd(1000, 5000), media.videoTrack({ seconds: 5 }))]);
  for (const [status, body, type, valid] of [[200, fileBody, "application/octet-stream", true],
    [200, "<html>Login</html>", "text/html", false], [200, "<html>Login</html>", "video/mp4", false],
    [200, "noise", "application/octet-stream", false], [403, "expired", "video/mp4", false], ["stale", fileBody, "video/mp4", false]]) {
    let current = true;
    const { handle, downloads, reads, rows } = setup({
      api: { "tabs.sendMessage": async () => current ? readHints(ui) : null },
      fetch: async () => {
        current = status !== "stale";
        return new Response(body, { status: current ? status : 200, headers: { "Content-Type": type } });
      },
    });
    const reply = await handle({ type: "check-page-video", tabId: tab.id, key: "page:" + file, page }, {});
    assert.equal(reply.ok, valid, String(status) + " " + type);
    assert.equal(rows().length, valid ? 1 : 0);
    assert.deepEqual(reads, [file]);
    assert.deepEqual(downloads, []);
  }
});

test("a small Blob response can identify a misleading filename, and the original Blob is unchanged", async () => {
  const url = "https://assets.example.org/video.mp4";
  const { handle, rows, reads } = setup();
  const ui = await panel({ handle, resources: [loaded(url, "text/plain")] });
  const { xhr } = pageWorld(undefined, connect(ui));
  const blob = new Blob([hls]);
  xhr.responseType = "blob";
  xhr.open("GET", url);
  xhr.finish(blob, "text/plain");
  for (let i = 0; i < 8 && !rows().length; i++) await sleep(5);
  assert.equal(await blob.text(), hls);
  assert.ok(rows().length === 2 && rows().every(r => r.kind === "hls"));
  assert.deepEqual(reads, []);
});

test("a POST or an ordinary .m3u audio list cannot be replayed as an HLS download", async () => {
  const url = "https://media.example.org/radio.m3u";
  const { headers, reads, rows, bg } = setup({ fetch: async () => response(url, "#EXTM3U\n#EXTINF:60,Recording\nsong.mp3") });
  headers(master, hlsMime, { method: "POST" });
  await settled();
  assert.deepEqual(reads, []);
  assert.deepEqual(rows(), []);
  assert.equal(bg.get("pendingPlaylists.size"), 0);
  headers(url, "audio/mpegurl", { type: "media" });
  await settled();
  assert.deepEqual(reads, [url]);
  assert.deepEqual(rows(), []);
});

test("an accepted live playlist can end or signal protection without a repeat network request", async () => {
  const live = "#EXTM3U\n#EXT-X-TARGETDURATION:8\n#EXTINF:8,\nsegment1.ts\n";
  for (const end of [true, false]) {
    const { handle, rows, reads } = setup();
    const ui = await panel({ handle, resources: [loaded(master)] });
    const { xhr } = pageWorld(undefined, connect(ui));
    xhr.open("GET", master);
    xhr.finish(live);
    await settled();
    assert.match(rows()[0].text, /LIVE/);
    xhr.open("GET", master);
    xhr.finish(live + (end ? "#EXT-X-ENDLIST\n" : '#EXT-X-KEY:METHOD=SAMPLE-AES,URI="redacted"\n'));
    await settled();
    if (end) assert.doesNotMatch(rows()[0].text, /LIVE/);
    else assert.equal(rows()[0].disabled, true);
    assert.deepEqual(reads, []);
  }
});

test("no blank target or wrong player can respond to a worker's video context menu", async () => {
  const { bg, downloads } = setup();
  await bg.listeners["contextMenus.onClicked"][0]({ menuItemId: "klippo-download", mediaType: "video", frameId: 5 }, tab);
  const message = bg.calls.find(c => c.name === "tabs.sendMessage" && c.args[1].type === "klippo-player-download");
  assert.equal(message?.args[2].frameId, 5);
  assert.deepEqual(downloads, []);
});

test("a callback for an unnamed, typed endpoint works after the browser's resource buffer fills", async () => {
  const observer = watch();
  const v = new Video({});
  const url = "https://media.example.org/ticket?id=42";
  v.source = { src: url, type: hlsMime };
  const ui = await panel({ globals: observer.globals, videos: [v] });
  assert.deepEqual(ui.reports(), []);
  observer.push(loaded(url, "application/octet-stream"));
  ui.tick();
  assert.deepEqual(ui.reports(), [url]);
});

test("a direct file mentioning a playlist and unrelated traffic never count as a fallback manifest", async () => {
  const observer = watch();
  const ui = await panel({ globals: observer.globals, videos: [new Video({})] });
  observer.push(loaded(file + "?from=video.m3u8", "application/octet-stream"),
    loaded(file + "?format=hls", "video/mp4"), loaded("https://sample.example.org/sub.vtt?source=master.m3u8", "text/vtt"));
  ui.tick();
  assert.deepEqual(ui.reports(), []);
});

test("variable HLS tracks use only referenced values and preserve signed query bytes after redirects", async () => {
  const url = "https://cdn.example.org/final/main.m3u8?ticket=one%252Btwo+three%2Ffour";
  const text = '#EXTM3U\n#EXT-X-DEFINE:NAME="path",VALUE="lesson"\n#EXT-X-DEFINE:QUERYPARAM="ticket"\n' +
    '#EXT-X-DEFINE:NAME="unused",VALUE="secret"\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="stereo",URI="{$path}/en.m3u8"\n' +
    '#EXT-X-STREAM-INF:RESOLUTION=1280x720,BANDWIDTH=1000000,AUDIO="stereo"\n{$path}/720.m3u8?token={$ticket}\n';
  for (const original of [true, false]) {
    const { bg, headers, handle, rows, reads, downloads } = setup({ fetch: async () => response(url, text) });
    if (original) {
      const resources = [];
      const ui = await panel({ players: [player()], handle, resources });
      headers(url);
      await settled();
      resources.push(loaded(master));
      const main = pageWorld(async () => response(url, text), connect(ui));
      await (await main.window.fetch(master)).text();
      for (let i = 0; i < 15 && !main.events.length; i++) await sleep(10);
      assert.equal(main.events.length, 1);
      assert.ok(!main.events[0].text.includes("secret"));
      assert.deepEqual(reads, []);
    } else {
      await handle({ type: "element-media", url: master, pageUrl: page });
    }
    await settled();
    const [choice] = rows();
    assert.equal(choice.url, "https://cdn.example.org/final/lesson/720.m3u8?token=one%2Btwo+three/four");
    assert.equal((await bg.context.downloadMedia(tab.id, choice.key)).ok, true);
    assert.equal(downloads[0].audio_url, "https://cdn.example.org/final/lesson/en.m3u8");
  }
});

test("an unresolved HLS variable never becomes a literal placeholder in a download", async () => {
  const { handle, rows, bg, downloads } = setup();
  const text = '#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1000\n{$missing}/stream.m3u8';
  await handle({ type: "player-playlist", text, url: master, request: master, observed: true });
  const [entry] = rows();
  assert.ok(entry.disabled && !entry.url.includes("missing"));
  assert.equal((await bg.context.downloadMedia(tab.id, entry.key)).ok, false);
  assert.deepEqual(downloads, []);
});

function desktopDash(build, text) {
  const url = "https://media.example.org/presentation.mpd";
  let sent;
  const bg = loadBackground({ api: {
    "runtime.sendNativeMessage": async (_, msg) => {
      if (msg.action === "config") return { status: "ok", extension_build: build };
      if (msg.action === "download") sent = msg;
      return { status: "ok" };
    },
  } });
  return bg.context.handleMessage({ type: "player-playlist", text, url, request: url, observed: true }, sender).then(() => ({
    items: plain(bg.context.visibleItems(tab.id)),
    download: async key => ({ result: await bg.context.downloadMedia(tab.id, key), sent }),
  }));
}

test("DASH periods share only compatible choices and use their combined duration for display and handoff", async () => {
  const section = (time, rate, extra = "") => '<Period duration="PT' + time + 'S"><AdaptationSet mimeType="video/mp4">' +
    '<Representation height="720" bandwidth="' + rate + '"/>' + extra + '</AdaptationSet></Period>';
  const xml = "<MPD>" + section(30, 2000000, '<Representation height="1080"/>') + section(60, 1000000) + "</MPD>";
  const { items, download } = await desktopDash(2026122902, xml);
  assert.equal(items.length, 1);
  assert.match(items[0].text, /720p.*1:30/);
  const { sent } = await download(items[0].key);
  assert.equal(sent.media.duration, 90);
  assert.ok(Math.abs(sent.media.estimate - 15000000) < 10);
  const legacy = await desktopDash(2026122901, xml);
  assert.ok(legacy.items[0].disabled);
  assert.equal((await legacy.download(legacy.items[0].key)).sent, undefined);
  const mismatch = await desktopDash(2026122902, xml.replace('height="720"', 'height="360"'));
  assert.ok(mismatch.items[0].disabled);
});

test("recordable dynamic DASH needs a compatible host and receives the live flag with no size", async () => {
  const xml = '<MPD type="dynamic"><Period><AdaptationSet contentType="video">' +
    '<SegmentTemplate media="$Time$.m4s"><SegmentTimeline><S t="0" d="4"/></SegmentTimeline></SegmentTemplate>' +
    '<Representation height="720" bandwidth="2000000"/></AdaptationSet></Period></MPD>';
  const { items, download } = await desktopDash(2026122902, xml);
  assert.match(items[0].text, /LIVE · Record.*720p/);
  const { sent } = await download(items[0].key);
  assert.equal(sent.media.live, true);
  assert.equal(sent.media.estimate, null);
  assert.equal(sent.media.duration, 0);
  for (const [version, body] of [[2026122901, xml], [2026122902, xml.replace("<Period>", "<Period><ContentProtection/>")],
    [2026122902, xml.replace("<Period>", "<Period/><Period>")]]) {
    const blocked = await desktopDash(version, body);
    assert.ok(blocked.items[0].disabled);
    assert.equal((await blocked.download(blocked.items[0].key)).sent, undefined);
  }
});

test("DASH changes from live to finished or protected replace every stale quality immediately", async () => {
  const url = "https://media.example.org/live.mpd";
  const live = '<MPD type="dynamic"><Period><AdaptationSet contentType="video">' +
    '<SegmentTemplate duration="1" media="$Number$.m4s"/><Representation height="720"/>' +
    '<Representation height="360"/></AdaptationSet></Period></MPD>';
  for (const protectedVideo of [true, false]) {
    const { handle, rows, downloads } = setup({ api: {
      "runtime.sendNativeMessage": async () => ({ status: "ok", extension_build: 2026122902 }),
    } });
    const submit = text => handle({ type: "player-playlist", url, request: url, text, observed: true });
    await submit(live);
    assert.equal(rows().length, 2);
    assert.match(rows()[0].text, /LIVE/);
    const first = rows()[0].key;
    const next = protectedVideo ? live.replace("<Period>", "<Period><ContentProtection/>") :
      live.replace('type="dynamic"', 'type="static" mediaPresentationDuration="PT42S"');
    await submit(next.replace('<Representation height="720"/>', ""));
    assert.equal(rows().length, 1);
    assert.equal(rows()[0].disabled, protectedVideo);
    if (protectedVideo) assert.match(rows()[0].note, /DRM/);
    else {
      assert.doesNotMatch(rows()[0].text, /LIVE/);
      assert.equal(rows()[0].duration, 42);
    }
    assert.equal((await handle({ type: "download-media", key: first })).ok, false);
    assert.deepEqual(downloads, []);
  }
});

test("a renewed master replaces signed video and audio, and stale rows cannot be handed off", async () => {
  const { bg, handle, rows, downloads } = setup();
  const body = sig => '#EXTM3U\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="lang",URI="audio.m3u8?sig=' + sig + '"\n' +
    '#EXT-X-STREAM-INF:BANDWIDTH=1000000,AUDIO="lang"\nvideo.m3u8?sig=' + sig;
  const submit = text => handle({ type: "player-playlist", url: master, request: master, text, observed: true });
  await submit(body("one"));
  const old = rows()[0];
  await submit(body("two%2Babc+def"));
  assert.equal(rows().length, 1);
  assert.equal(rows()[0].url, new URL("video.m3u8?sig=two%2Babc+def", master).href);
  assert.equal((await bg.context.downloadMedia(tab.id, old.key)).ok, false);
  assert.equal((await bg.context.downloadMedia(tab.id, rows()[0].key)).ok, true);
  assert.equal(downloads[0].url, rows()[0].url);
  assert.equal(downloads[0].audio_url, new URL("audio.m3u8?sig=two%2Babc+def", master).href);
  await submit(body("two%2Babc+def").split("\n").filter(l => !l.includes("TYPE=AUDIO")).join("\n"));
  assert.doesNotMatch(rows()[0].text, /with audio/);
});

test("a fresh signed response retires only its previous file in the same frame", async () => {
  const { bg, headers, rows, downloads } = setup();
  const send = (sig, id, frameId = 0) => headers(file + "?asset=" + id + "&sig=" + sig, "video/mp4", { frameId });
  send("before", 1);
  send("before", 2);
  send("elsewhere", 1, 9);
  await settled();
  send("after", 1);
  await settled();
  const old = file + "?asset=1&sig=before";
  assert.equal(rows().length, 3);
  assert.ok(rows().every(row => row.url !== old));
  assert.equal((await bg.context.downloadMedia(tab.id, old)).ok, false);
  assert.equal(downloads.length, 0);
  send("before", 1);
  await settled();
  assert.equal(rows().length, 3);
  assert.ok(rows().every(row => row.url !== old));
  send("before", 1, 12);
  await settled();
  assert.deepEqual(plain(rows().find(row => row.url === old).frames), [12], "another frame can still own that URL");
  bg.context.clearTab(tab.id);
  assert.equal(bg.get("replaced.size"), 0);
});

test("updated live headers, sliding windows and partial-only playlists check the connected build", async () => {
  const h = '#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXT-X-MEDIA-SEQUENCE:9\n#EXT-X-MAP:URI="first.mp4"\n#EXTINF:4,\none.m4s';
  for (const build of [2026122902, 2026122903, 2026122904]) {
    for (const mode of ["split", "slide", "partial"]) {
      const { bg, handle, rows } = setup({ api: {
        "runtime.sendNativeMessage": async () => ({ status: "ok", extension_build: build }),
      } });
      const submit = text => handle({ type: "player-playlist", url: master, request: master, text, observed: true });
      await submit(h);
      const next = mode === "split" ? h + '\n#EXT-X-DISCONTINUITY\n#EXT-X-MAP:URI="new.mp4"\n#EXTINF:4,\ntwo.m4s' :
        mode === "slide" ? h.replace(":9", ":10").replace("first.mp4", "new.mp4") :
        h.split("#EXTINF")[0] + '#EXT-X-PART-INF:PART-TARGET=0.5\n#EXT-X-PART:DURATION=0.5,URI="part.m4s"';
      await submit(next);
      const allowed = build >= (mode === "partial" ? 2026122904 : 2026122903);
      assert.equal(rows()[0].disabled, !allowed, mode + build);
      assert.equal((await bg.context.downloadMedia(tab.id, rows()[0].key)).ok, allowed);
      if (mode === "slide") {
        await submit(h);
        assert.equal(bg.get("media").get(tab.id)[0].hlsSequence, 10);
      }
    }
  }
});

test("multi-angle video keeps labels, inherited audio, variable addresses and the exact camera choice", async () => {
  const body = '#EXTM3U\n#EXT-X-DEFINE:NAME="dir",VALUE="class"\n' +
    '#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="sound",URI="sound.m3u8"\n' +
    '#EXT-X-MEDIA:TYPE=VIDEO,GROUP-ID="view",NAME="Speaker",DEFAULT=YES,AUTOSELECT=YES\n' +
    '#EXT-X-MEDIA:TYPE=VIDEO,GROUP-ID="view",NAME="Slides",URI="{$dir}/slides.m3u8?sig=b%2Bt"\n' +
    '#EXT-X-STREAM-INF:BANDWIDTH=2000000,VIDEO="view",AUDIO="sound",RESOLUTION=1280x720\nspeaker.m3u8';
  const { bg, handle, rows, downloads } = setup();
  const ui = await panel({ videos: [new Video({})], handle, resources: [loaded(master)] });
  const { xhr } = pageWorld(undefined, connect(ui));
  xhr.open("GET", master);
  xhr.finish(body);
  await settled();
  assert.equal(rows().length, 2);
  assert.match(rows()[0].text, /Speaker.*720p/);
  const slides = rows().find(row => row.text.includes("Slides"));
  assert.match(slides.text, /720p.*with audio/);
  assert.equal((await bg.context.downloadMedia(tab.id, slides.key)).ok, true);
  assert.equal(downloads[0].url, new URL("class/slides.m3u8?sig=b%2Bt", master).href);
  assert.equal(downloads[0].audio_url, new URL("sound.m3u8", master).href);
  assert.equal(downloads[0].master_url, master);
});

test("partial live requests share a playlist and keep private part and header queries out of messages", async () => {
  const { bg, handle, rows } = setup({ api: {
    "runtime.sendNativeMessage": async () => ({ status: "ok", extension_build: 2026122904 }),
  } });
  const first = master + "&_HLS_msn=9&_HLS_part=1&_HLS_skip=YES", next = master.replace("?", "?_HLS_msn=10&");
  assert.equal(bg.context.mediaKey(master + "&_HLS_part=custom"), master + "&_HLS_part=custom");
  const ui = await panel({ videos: [new Video({})], handle, resources: [loaded(first), loaded(next)] });
  const { xhr, events } = pageWorld(undefined, connect(ui));
  for (const [i, uri] of [first, next].entries()) {
    xhr.open("GET", uri);
    xhr.finish('#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXT-X-MAP:URI="init?private=' + i + '"\n' +
      '#EXT-X-PART-INF:PART-TARGET=0.5\n#EXT-X-PART:DURATION=0.5,URI="p.m4s?private=' + i + '"');
    await settled();
  }
  assert.equal(events.length, 2);
  assert.doesNotMatch(JSON.stringify(events), /private/);
  assert.equal(rows().length, 1);
  assert.equal(rows()[0].url, master);
  assert.equal(bg.get("media").get(tab.id)[0].hlsSections, true);
  assert.equal(rows()[0].disabled, false);
});

test("multi-period live DASH needs a new enough desktop and timed compatible tracks", async () => {
  const period = h => '<Period duration="PT2S"><AdaptationSet mimeType="video/mp4"><SegmentTemplate media="$Number$.m4s">' +
    '<SegmentTimeline><S t="0" d="1" r="1"/></SegmentTimeline></SegmentTemplate>' +
    '<Representation height="' + h + '" bandwidth="500000"/></AdaptationSet></Period>';
  const xml = '<MPD type="dynamic">' + period(720) + period(720) + '</MPD>';
  const ok = await desktopDash(2026122904, xml);
  assert.equal(ok.items[0].disabled, false);
  assert.equal((await ok.download(ok.items[0].key)).sent.media.live, true);
  for (const [version, body] of [[2026122903, xml], [2026122904, xml.replace('height="720"', 'height="480"')],
    [2026122904, xml.replace(/<SegmentTemplate[^>]*>/, "")], [2026122904, xml.replace(' duration="PT2S"', "")]]) {
    const result = await desktopDash(version, body);
    assert.equal(result.items[0].disabled, true);
    assert.equal((await result.download(result.items[0].key)).sent, undefined);
  }
});

test("a complete HLS resource or final static DASH refresh clears a previous live capability warning", async () => {
  const { handle, rows } = setup({ api: {
    "runtime.sendNativeMessage": async () => ({ status: "ok", extension_build: 2026122903 }),
  } });
  const submit = (url, text) => handle({ type: "player-playlist", text, url, request: url, observed: true });
  const header = "#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXT-X-MEDIA-SEQUENCE:1\n";
  await submit(master, header + '#EXT-X-PART:DURATION=1,URI="partial.m4s"');
  assert.equal(rows()[0].disabled, true);
  await submit(master, header + '#EXTINF:2,\ncomplete.m4s\n#EXT-X-ENDLIST');
  assert.equal(rows()[0].disabled, false);
  const url = "https://media.example.org/live.mpd";
  const period = '<Period duration="PT2S"><AdaptationSet mimeType="video/mp4">' +
    '<SegmentTemplate media="$Time$.m4s"><SegmentTimeline><S t="0" d="1"/></SegmentTimeline></SegmentTemplate>' +
    '<Representation height="720"/></AdaptationSet></Period>';
  const body = '<MPD type="dynamic">' + period + period + '</MPD>';
  await submit(url, body);
  assert.ok(rows().some(i => i.url === url && i.disabled));
  await submit(url, body.replace("dynamic", "static"));
  assert.ok(rows().some(i => i.kind === "dash" && !i.disabled && !i.text.includes("LIVE")));
});

test("a late Fetch or XHR response cannot undo a newer master or re-add its old audio", async () => {
  for (const older of ["fetch", "xhr"]) {
    const { bg, handle, rows, downloads } = setup();
    const ui = await panel({ videos: [new Video({})], handle, resources: [loaded(master)] });
    let resolve;
    const main = pageWorld(() => new Promise(done => { resolve = done; }), connect(ui));
    const body = token => '#EXTM3U\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="a",URI="voice.m3u8?token=' + token + '"\n' +
      '#EXT-X-STREAM-INF:BANDWIDTH=1500000,AUDIO="a"\ncam.m3u8?token=' + token;
    const fetch = () => main.window.fetch(master).then(res => res.text());
    const xhr = main.xhr;
    let result;
    if (older === "fetch") result = fetch();
    xhr.open("GET", master);
    if (older === "xhr") result = fetch();
    if (older === "xhr") resolve(response(master, body("latest")));
    else xhr.finish(body("latest"));
    await settled();
    if (older === "xhr") xhr.finish(body("old"));
    else resolve(response(master, body("old")));
    assert.equal(await result, body(older === "xhr" ? "latest" : "old"));
    await settled();
    assert.equal(rows().length, 1);
    assert.equal(main.events.length, 1);
    assert.equal((await bg.context.downloadMedia(tab.id, rows()[0].key)).ok, true);
    assert.match(downloads[0].url, /cam\.m3u8\?token=latest$/);
    assert.match(downloads[0].audio_url, /voice\.m3u8\?token=latest$/);
    xhr.open("GET", master);
    xhr.finish(body("renewed"));
    await settled();
    const url = downloads[0].audio_url;
    const text = "#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXTINF:4,\na.ts\n#EXT-X-ENDLIST";
    assert.equal((await handle({ type: "player-playlist", text, url, request: url, observed: true })).ok, false);
    assert.equal(rows().length, 1);
    assert.match(rows()[0].url, /token=renewed$/);
  }
});

test("a finished low-latency tail counts only completed parts without a parent", async () => {
  const { handle, rows } = setup({ api: {
    "runtime.sendNativeMessage": async () => ({ status: "ok", extension_build: 2026122904 }),
  } });
  const text = '#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXT-X-PART:DURATION=1,URI="one.m4s"\n' +
    '#EXTINF:2,\n#EXT-X-BYTERANGE:4096@0\nfull.m4s\n#EXT-X-PART:DURATION=1,URI="end.m4s"\n#EXT-X-ENDLIST';
  await handle({ type: "player-playlist", url: master, request: master, text, observed: true });
  assert.equal(rows()[0].duration, 3);
  assert.notEqual(rows()[0].size, 4096);
  assert.equal(rows()[0].disabled, false);
});

test("two same-size direct clips distinguished only by opaque tokens stay selectable", async () => {
  const { bg, headers, handle, downloads, rows } = setup();
  const urls = ["clipA", "clipB"].map(key => file + "?token=" + key + "&quality=hd");
  for (const url of urls) {
    headers(url, "video/mp4", { responseHeaders: [
      { name: "content-type", value: "video/mp4" }, { name: "content-length", value: "1900000" },
    ] });
    await settled();
    await handle({ type: "element-media", url, mime: "video/mp4", width: 1280, height: 720 });
  }
  assert.deepEqual(rows().map(v => v.url).sort(), urls);
  for (const url of urls) assert.ok((await bg.context.downloadMedia(tab.id, url)).ok);
  assert.deepEqual(downloads.map(d => d.url), urls);
});

test("XHR XML documents retain DASH camera names, without forwarding private BaseURL values", async () => {
  const src = "https://cdn.example.org/lesson.php?id=42";
  const xml = '<MPD mediaPresentationDuration="PT4S"><Period><BaseURL>primary/?secret</BaseURL><BaseURL>backup/</BaseURL>' +
    ['<Viewpoint value="left &amp; wide"/><Label>Board</Label>', '<Viewpoint value="right"/><Label>Presenter</Label>']
    .map((angle, i) => '<AdaptationSet mimeType="video/mp4">' + angle + '<Representation height="720" bandwidth="' +
      (900000 + i * 300000) + '"/></AdaptationSet>').join("") + '</Period></MPD>';
  const sent = [];
  const { bg, handle, rows } = setup({ api: { "runtime.sendNativeMessage": async (_, msg) => {
    if (msg.action === "download") sent.push(msg);
    return { status: "ok", extension_build: 2026122905 };
  } } });
  const ui = await panel({ handle, resources: [{ ...loaded(src, "application/xml"), initiatorType: "xmlhttprequest" }] });
  const { xhr, events } = pageWorld(undefined, connect(ui));
  xhr.responseType = "document";
  for (const [method, name] of [["GET", "html"], ["POST", "MPD"], ["GET", "MPD"]]) {
    xhr.open(method, src);
    xhr.finish({ documentElement: { localName: name, outerHTML: xml } }, "application/xml");
    await settled();
  }
  assert.equal(events.length, 1);
  assert.doesNotMatch(events[0].text, /secret|primary|backup/);
  assert.equal(rows().length, 2);
  const board = rows().find(r => r.text.includes("Board"));
  assert.ok(rows().some(r => r.text.includes("Presenter") && !r.disabled));
  assert.ok((await bg.context.downloadMedia(tab.id, board.key)).ok);
  assert.equal(sent[0].url, src + "#height=720&view=v%3Aleft+%26+wide");
  const old = await desktopDash(2026122904, xml);
  assert.ok(old.items.length === 2 && old.items.every(i => i.disabled && /update/i.test(i.note)));
  assert.equal((await old.download(old.items[0].key)).sent, undefined);
});

test("HLS declared gaps do not inflate duration or size and older hosts cannot save an incomplete choice", async () => {
  const text = "#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXTINF:1,\n#EXT-X-BYTERANGE:1200000@0\nall.ts\n" +
    "#EXTINF:2,\n#EXT-X-GAP\n#EXT-X-BYTERANGE:3000000\nall.ts\n#EXTINF:3,\n#EXT-X-BYTERANGE:1800000\nall.ts\n#EXT-X-ENDLIST";
  for (const build of [2026122904, 2026122905]) {
    const { bg, handle, rows } = setup({ api: { "runtime.sendNativeMessage": async () => ({ status: "ok", extension_build: build }) } });
    const ui = await panel({ handle, resources: [loaded(master)] });
    const { xhr } = pageWorld(undefined, connect(ui));
    xhr.open("GET", master);
    xhr.finish(text);
    await sleep(15);
    const [item] = rows();
    assert.equal(item.duration, 4);
    assert.equal(item.size, 3000000);
    assert.equal(item.disabled, build < 2026122905);
    assert.equal((await bg.context.downloadMedia(tab.id, item.key)).ok, !item.disabled);
  }
});

test("JSON-LD video encodings, scoped microdata and explicit preloads stay local until checked", async () => {
  const typed = "https://media.example.org/watch.php?id=42";
  const video = { "@type": "VideoObject", encoding: [
    { "@type": "MediaObject", contentUrl: typed, encodingFormat: "video/mp4" },
    { "@type": "ImageObject", contentUrl: "/poster.mp4" },
    { "@type": "MediaObject", contentUrl: "/audio.mp4", encodingFormat: "audio/mp4" },
    { "@type": "MediaObject", contentUrl: "/protected.mp4", encrypted: true },
  ] };
  const ui = await panel({ metadata: [jsonLD({ "@type": "Course", subjectOf: video }),
    jsonLD({ "@type": "MediaObject", contentUrl: "/unrelated.mp4" })] });
  const orig = ui.document.querySelectorAll;
  const micro = (itemtype, content) => {
    const scope = Object.assign(new Element("div"), { itemtype });
    return Object.assign(new Element("meta"), { content, closest: () => scope });
  };
  const preload = Object.assign(new Element("link"), { href: file, type: "video/mp4" });
  ui.document.querySelectorAll = s => s.startsWith("link[") ? [preload] :
    s.startsWith("[itemprop") ? [micro("https://schema.org/VideoObject", master), micro("https://schema.org/Person", "/private.mp4")] : orig(s);
  assert.deepEqual(readHints(ui).hints.map(h => h.url), [file, master, typed]);
  const payload = Buffer.concat([media.box("free", Buffer.alloc(90000)), media.ftyp(), media.box("moov", media.videoTrack()),
    media.box("mdat", Buffer.alloc(800000))]);
  const { handle, reads, downloads, rows } = setup({
    api: { "tabs.sendMessage": async () => readHints(ui) },
    fetch: async () => new Response(payload, { headers: { "content-type": "application/octet-stream", "content-length": String(payload.length) } }),
  });
  const hint = (await handle({ type: "page-suggestions", tabId: tab.id }, {})).items.find(item => item.url === typed);
  assert.match(hint.text, /^MP4/);
  assert.deepEqual(reads, []);
  assert.equal((await handle({ type: "check-page-video", tabId: tab.id, key: hint.key, page }, {})).ok, true);
  assert.deepEqual(reads, [typed]);
  assert.equal(rows()[0].url, typed);
  assert.deepEqual(downloads, []);
});

test("DASH mirror and terminal-number features check host support independently of cameras", async () => {
  for (const extra of ['<BaseURL>one/</BaseURL><BaseURL>two/</BaseURL>',
    '<SegmentTemplate media="$Number$.m4s" startNumber="7" endNumber="8" duration="2"/>']) {
    const xml = '<MPD><Period><AdaptationSet mimeType="video/mp4">' + extra +
      '<Representation height="720" bandwidth="1000000"/></AdaptationSet></Period></MPD>';
    const legacy = await desktopDash(2026122904, xml);
    assert.equal(legacy.items[0].disabled, true);
    assert.equal((await legacy.download(legacy.items[0].key)).sent, undefined);
    const updated = await desktopDash(2026122905, xml);
    assert.equal(updated.items[0].disabled, false);
    assert.ok((await updated.download(updated.items[0].key)).sent);
  }
});

test("a newly advertised DASH camera retires the previous choice while a single labeled view still works on older builds", async () => {
  const manifest = view => '<MPD><Period><AdaptationSet mimeType="video/mp4"><Viewpoint value="' + view +
    '"/><Label>' + view + '</Label><Representation height="720"/></AdaptationSet></Period></MPD>';
  const legacy = await desktopDash(2026122904, manifest("Board"));
  assert.equal(legacy.items[0].disabled, false);
  const { bg, handle, rows } = setup({ api: { "runtime.sendNativeMessage": async () => ({ status: "ok", extension_build: 2026122905 }) } });
  const url = "https://media.example.org/master.mpd";
  const show = view => handle({ type: "player-playlist", text: manifest(view), url, request: url, observed: true });
  await show("Board");
  const old = rows()[0];
  await show("Presenter");
  assert.equal(rows().length, 1);
  assert.match(rows()[0].text, /Presenter/);
  assert.equal((await bg.context.downloadMedia(tab.id, old.key)).ok, false);
});

test("pre-play video attributes and local JSON-LD graph links stay scoped to unprotected players", async () => {
  const ui = await panel({ metadata: [jsonLD({ "@graph": [
    { "@type": "schema:VideoObject", encoding: { "@id": "#media" }, contentUrl: { "@id": file } },
    { "@type": "MediaObject", "@id": "#media", contentUrl: master },
    { "@type": "MediaObject", "@id": "#other", contentUrl: "/unrelated.mp4" },
  ] })] });
  const query = ui.document.querySelectorAll;
  const video = Object.assign(new Element("video"), { "data-hls-url": "/hls-api", "data-video-url": "/movie.mp4" });
  const source = Object.assign(new Element("source"), { "data-lazy-src": "/lazy.webm" });
  const drm = Object.assign(new Element("video"), { "data-mp4": "/locked.mp4", mediaKeys: {} });
  ui.document.querySelectorAll = s => s.startsWith("video, video > source") ? [video, source, drm] : query(s);
  const hints = readHints(ui).hints;
  assert.deepEqual(hints.map(h => h.url).sort(), [file, master, ...["/movie.mp4", "/hls-api", "/lazy.webm"].map(x => new URL(x, page).href)].sort());
  assert.equal(hints.find(h => h.url.endsWith("/hls-api")).kind, "hls");
  assert.deepEqual(ui.reports(), []);
});

async function playerMenu(body, build = 2026122906, languages = []) {
  const smooth = body.startsWith("<SmoothStreamingMedia");
  const dash = body.startsWith("<MPD");
  const type = smooth ? "application/vnd.ms-sstr+xml" : dash ? "application/dash+xml" : hlsMime;
  const url = smooth ? "https://cdn.example.org/lesson.ism/Manifest" : dash ? "https://cdn.example.org/lesson.mpd" : master;
  const app = setup({ api: { "runtime.sendNativeMessage": async (_, msg) => {
    if (msg.action === "download") app.downloads.push(msg);
    return { status: "ok", extension_build: build, audio_languages: languages };
  } } });
  const ui = await panel({ videos: [new Video({})], handle: app.handle,
    resources: [{ ...loaded(url, type), initiatorType: "xmlhttprequest" }] });
  const { xhr, events } = pageWorld(undefined, connect(ui));
  const data = app.headers(url, type);
  await settled();
  xhr.open("GET", url);
  xhr.responseType = "text";
  xhr.finish(body, type);
  app.fire("onCompleted", data);
  await sleep(35);
  const items = app.rows();
  if (items[0]) await app.bg.context.downloadMedia(tab.id, items[0].key);
  return { items, events, sent: app.downloads[0] };
}

test("the HLS picker excludes previews, puts video first and respects default in-band audio", async () => {
  for (const tag of ["I-FRAMES-ONLY", "IMAGES-ONLY"]) {
    const preview = await playerMenu("#EXTM3U\n#EXT-X-" + tag + "\n#EXT-X-TARGETDURATION:3\n#EXTINF:3,\nseek.ts\n#EXT-X-ENDLIST");
    assert.deepEqual(preview.items, []);
    assert.equal(preview.sent, undefined);
  }
  const hls = '#EXTM3U\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="a",NAME="English",LANGUAGE="en",DEFAULT=YES\n' +
    '#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="a",NAME="Dub",LANGUAGE="de",DEFAULT=NO,AUTOSELECT=YES,URI="de.m3u8"\n' +
    '#EXT-X-STREAM-INF:BANDWIDTH=180000,CODECS="mp4a.40.2"\nsound.m3u8\n' +
    '#EXT-X-STREAM-INF:BANDWIDTH=110000,RESOLUTION=320x180,AUDIO="a",CODECS="avc1.4d401f,mp4a.40.2"\nmovie.m3u8\n';
  const { items, sent } = await playerMenu(hls);
  assert.match(items[0].text, /180p.*with audio/);
  assert.match(items[1].text, /Audio only/);
  assert.equal(sent.url, new URL("movie.m3u8", master).href);
  assert.equal(sent.audio_url, "");
  assert.equal(sent.media.expects_audio, true);
});

test("DASH drops trick modes, keeps sparse audio and signals when a mixed container needs a newer desktop", async () => {
  const video = '<MPD mediaPresentationDuration="PT8S"><Period><AdaptationSet id="10" mimeType="video/mp4">' +
    '<Representation id="main" height="720" codecs="avc1.64001F" bandwidth="2200000"/></AdaptationSet>';
  const seek = '<AdaptationSet id="11" mimeType="video/mp4"><EssentialProperty schemeIdUri="http://dashif.org/guidelines/trickmode" value="10"/>' +
    '<Representation id="seek" height="1080" bandwidth="500000"/></AdaptationSet>';
  const end = "</Period></MPD>";
  for (const properties of ['codecs="mp4a.40.2"', 'audioSamplingRate="48000"', ""]) {
    const audio = '<AdaptationSet lang="en">' + (!properties ? '<ContentComponent contentType="audio"/>' : "") +
      '<Representation id="s" ' + properties + ' bandwidth="128000"/></AdaptationSet>';
    const { items, sent } = await playerMenu(video + seek + audio + end);
    assert.equal(items.length, 1);
    assert.match(items[0].text, /720p.*2\.22 MB.*with audio/);
    assert.equal(sent.media.expects_audio, true);
    assert.match(sent.url, /#height=720$/);
  }
  const pair = video + '<AdaptationSet mimeType="audio/webm"><Representation id="a" codecs="opus" bandwidth="128000"/></AdaptationSet>' + end;
  const ready = await playerMenu(pair);
  assert.match(ready.items[0].text, /MKV \(FFmpeg\).*with audio/);
  assert.match(ready.sent.filename, /\.mkv$/);
  const old = await playerMenu(pair, 2026122905);
  assert.ok(old.items[0].disabled);
  assert.equal(old.sent, undefined);
});

const smoothManifestSample = `<SmoothStreamingMedia MajorVersion="2" Duration="20000000">
<StreamIndex Type="video" Chunks="2" Url="levels({bitrate})/video({start time})">
<QualityLevel Bitrate="500000" FourCC="H264" MaxWidth="320" MaxHeight="240" CodecPrivateData="0000000167640014acb20283f60220000003002000000601e285490000000168ebccb22c"/>
<c t="0" d="10000000" r="2"/>
</StreamIndex>
<StreamIndex Type="audio" Language="en" Chunks="2" Url="levels({bitrate})/audio({start_time})">
<QualityLevel Bitrate="96000" FourCC="AACL" SamplingRate="48000" Channels="2" CodecPrivateData="119056e500"/>
<c t="0" d="10000000"/><c d="10000000"/>
</StreamIndex>
</SmoothStreamingMedia>`;

test("Smooth Streaming retains clear quality and duration, checks the host and omits protected data", async () => {
  const sample = smoothManifestSample;
  const { items, sent, events } = await playerMenu(sample);
  assert.match(items[0].text, /240p.*Smooth Streaming.*145\.5 KB.*0:02.*with audio/);
  assert.match(sent.url, /lesson\.ism\/Manifest#height=240$/);
  assert.doesNotMatch(JSON.stringify(events), /CodecPrivateData|start.time|119056e500/);
  const live = await playerMenu(sample.replace("Duration=", 'IsLive="true" Duration='));
  assert.match(live.items[0].text, /LIVE · Record/);
  assert.equal(live.sent.media.live, true);
  assert.equal(live.sent.media.estimate, null);
  const old = await playerMenu(sample, 2026122905);
  assert.match(old.items[0].note, /Update Klippo/);
  assert.equal(old.sent, undefined);
  const drm = await playerMenu(sample.replace("<StreamIndex", "<Protection><ProtectionHeader>private</ProtectionHeader></Protection><StreamIndex"));
  assert.match(drm.items[0].note, /DRM/);
  assert.equal(drm.sent, undefined);
  assert.doesNotMatch(JSON.stringify(drm.events), /private/);
});

test("an inline HLS pair needs two checked media playlists and never hands off a missing or unsafe track", async () => {
  const child = "#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXTINF:4,\npiece.ts\n#EXT-X-ENDLIST\n";
  const audio = new URL("audio.m3u8?sig=a%2Bb", master).href;
  let listed = audio, second = child.replace("#EXTINF", "#EXT-X-KEY:METHOD=SAMPLE-AES\n#EXTINF");
  const { bg, handle, rows, reads, downloads } = setup({
    api: { "tabs.sendMessage": async () => ({ page, hints: [{ url: master, mime: hlsMime, kind: "hls", audio: listed }] }) },
    fetch: async (url, options) => {
      assert.equal(options.credentials, "omit");
      assert.equal(options.redirect, "error");
      assert.equal(options.referrerPolicy, "no-referrer");
      return response(url, url === master ? child : second);
    },
  });
  const suggest = async () => (await handle({ type: "page-suggestions", tabId: tab.id }, {})).items;
  const hint = (await suggest())[0];
  assert.match(hint.text, /Video \+ audio/);
  assert.deepEqual(reads, []);
  const check = () => handle({ type: "check-page-video", key: hint.key, tabId: tab.id, page }, {});
  listed = "https://127.0.0.1/track.m3u8";
  assert.equal((await suggest()).length, 0);
  listed = new URL("switched.m3u8", master).href;
  assert.equal((await check()).ok, false);
  assert.deepEqual(reads, []);
  listed = audio;
  assert.equal((await check()).ok, false);
  assert.deepEqual(rows(), []);
  second = child;
  assert.ok((await check()).ok);
  assert.deepEqual(reads, [master, audio, master, audio]);
  assert.equal(rows().length, 1);
  assert.match(rows()[0].text, /with audio/);
  assert.deepEqual(downloads, []);
  await bg.context.downloadMedia(tab.id, rows()[0].key);
  assert.equal(downloads[0]?.url, master);
  assert.equal(downloads[0]?.audio_url, audio);
  assert.equal(downloads[0]?.media.expects_audio, true);
});

test("same-address DASH updates retire old qualities and send only a current height", async () => {
  const url = "https://cdn.example.org/fixed.mpd", type = "application/dash+xml";
  const app = setup();
  const ui = await panel({ videos: [new Video({})], handle: app.handle,
    resources: [{ ...loaded(url, type), initiatorType: "xmlhttprequest" }] });
  const { xhr } = pageWorld(undefined, connect(ui));
  for (const [n, options] of [[360], [1080, 360], [1080]].entries()) {
    const body = '<MPD mediaPresentationDuration="PT90S"><Period><AdaptationSet mimeType="video/mp4">' +
      options.map(height => '<Representation height="' + height + '" bandwidth="2500000"/>').join("") +
      '</AdaptationSet></Period></MPD>';
    const data = app.headers(url, type, { requestId: "r" + n });
    await settled();
    xhr.open("GET", url);
    xhr.responseType = "text";
    xhr.finish(body, type);
    app.fire("onCompleted", data);
    await sleep(35);
    assert.deepEqual(app.rows().map(r => r.height), options);
  }
  assert.equal((await app.bg.context.downloadMedia(tab.id, url + "#height=360")).ok, false);
  await app.bg.context.downloadMedia(tab.id, app.rows()[0].key);
  assert.deepEqual(app.downloads.map(d => d.url), [url + "#height=1080"]);
});

test("one DASH camera keeps same-height frame rates, codecs and HDR ranges through handoff", async () => {
  const body = '<MPD><Period><AdaptationSet mimeType="video/mp4" width="1920" height="1080" frameRate="60">' +
    '<Representation frameRate="30000/1001" bandwidth="1000" codecs="avc1.42"/>' +
    '<Representation codecs="avc1.42" bandwidth="2000"/><Representation codecs="hvc1.1" bandwidth="3000"/>' +
    '<Representation codecs="hvc1.1" bandwidth="4000"><SupplementalProperty schemeIdUri="urn:mpeg:mpegB:cicp:TransferCharacteristics" value="16"/>' +
    '<BaseURL>https://example.org/movie.mp4?secret=never</BaseURL></Representation></AdaptationSet></Period></MPD>';
  const { items, sent, events } = await playerMenu(body, 2026122907);
  assert.equal(items.length, 4);
  assert.ok(items.every(row => !row.disabled));
  assert.match(items[0].text, /HEVC · 60 fps · HDR \(PQ\)/);
  assert.ok(items.some(row => row.text.includes("H.264 · 29.97 fps") && row.key.endsWith("encoding=1920-1080-avc1-29970-0")));
  assert.match(sent.url, /#height=1080&encoding=1920-1080-hvc1-60000-16$/);
  assert.doesNotMatch(JSON.stringify(events), /secret=never/);
  const old = await playerMenu(body, 2026122906);
  assert.equal(old.items.filter(row => !row.disabled).length, 1);
  assert.match(old.sent.url, /#height=1080$/);
});

test("sparse DASH recognizes video codecs without converting captions, images or audio to video", async () => {
  const wrap = attrs => '<MPD><Period><AdaptationSet><Representation ' + attrs + '/></AdaptationSet>' +
    '<AdaptationSet mimeType="audio/mp4"><Representation codecs="mp4a.40.2"/></AdaptationSet></Period></MPD>';
  for (const attrs of ['codecs="avc1.42" width="1920"', 'codecs="avc1.42" frameRate="25"']) {
    const current = await playerMenu(wrap(attrs), 2026122907);
    assert.match(current.items[0].text, /H\.264.*with audio/);
    assert.match(current.sent.url, /#height=0$/);
    assert.equal((await playerMenu(wrap(attrs), 2026122906)).sent, undefined);
  }
  const { bg } = setup();
  for (const attrs of ['codecs="avc1" contentType="image"', 'codecs="mp4a.40.2"', 'codecs="wvtt"',
    'codecs="av01" audioSamplingRate="44100"', 'width="1920"']) {
    assert.equal(bg.context.dashRepresentations(wrap(attrs)).some(r => r.mime.startsWith("video/")), false);
  }
});

test("equal-height HLS rows identify the frame rate and video range for each address", async () => {
  const variant = (rate, range) => '#EXT-X-STREAM-INF:BANDWIDTH=1200000,RESOLUTION=1920x1080,CODECS="avc1.42,mp4a.40.2",FRAME-RATE=' +
    rate + ',VIDEO-RANGE=' + range + '\n' + range + '.m3u8\n';
  const { items } = await playerMenu("#EXTM3U\n" + variant(30, "SDR") + variant(60, "HLG"));
  assert.equal(items.length, 2);
  assert.match(items.find(r => r.url.endsWith("/SDR.m3u8")).text, /30 fps · SDR/);
  assert.match(items.find(r => r.url.endsWith("/HLG.m3u8")).text, /60 fps · HDR \(HLG\)/);
});

test("inline DASH verifies video and sound, rejects encrypted and unrelated audio, then hands off the checked pair", async () => {
  const video = "https://cdn.example.org/show.mp4";
  const sound = "https://cdn.example.org/sound.m4a";
  const body = track => Buffer.concat([media.ftyp(), media.box("moov", track), media.box("mdat", Buffer.alloc(400000))]);
  const picture = body(media.videoTrack());
  const good = body(media.audioTrack());
  let audio = good, listed = sound;
  const { bg, handle, rows, downloads, reads } = setup({
    api: { "tabs.sendMessage": async () => ({ page, hints: [
      { url: video, audio: listed, kind: "file", mime: "video/mp4", dashFile: true },
    ] }) },
    fetch: async (url, options) => {
      assert.equal(options.credentials, "omit");
      assert.equal(options.redirect, "error");
      assert.equal(options.referrerPolicy, "no-referrer");
      const data = url === sound ? audio : picture;
      if (!data) return new Response("expired", { status: 403 });
      return response(url, data, url === sound ? "audio/mp4" : "video/mp4", { "content-length": String(data.length) });
    },
  });
  const suggest = async () => (await handle({ type: "page-suggestions", tabId: tab.id }, {})).items;
  const hint = (await suggest())[0];
  assert.match(hint.text, /Video \+ audio/);
  const check = () => handle({ type: "check-page-video", key: hint.key, tabId: tab.id, page }, {});
  listed = "https://other.example.org/sound.m4a";
  assert.deepEqual(plain(await suggest()), []);
  assert.equal((await check()).ok, false);
  assert.deepEqual(reads, []);
  listed = sound;
  for (audio of [picture, null, body(media.audioTrack({ seconds: 45 })), body(media.audioTrack({ codec: "enca" })),
    Buffer.concat([media.ftyp(), media.box("moov", media.audioTrack())])]) {
    assert.equal((await check()).ok, false);
    assert.deepEqual(rows(), []);
  }
  audio = good;
  assert.ok((await check()).ok);
  assert.equal(rows().length, 1);
  assert.equal(rows()[0].size, good.length + picture.length);
  assert.match(rows()[0].text, /with audio/);
  assert.deepEqual(downloads, []);
  await bg.context.downloadMedia(tab.id, rows()[0].key);
  assert.equal(downloads[0]?.url, video);
  assert.equal(downloads[0]?.audio_url, sound);
  assert.equal(downloads[0]?.media.expects_audio, true);
});

test("the latest DASH response wins a burst and replaces even restored worker rows", async () => {
  const url = "https://cdn.example.org/fixed.mpd";
  const update = (app, height) => app.handle({ type: "player-playlist", url, request: url, observed: true,
    text: '<MPD><Period><AdaptationSet mimeType="video/mp4"><Representation height="' + height +
      '"/></AdaptationSet></Period></MPD>' });
  const app = setup();
  await Promise.all([update(app, 360), update(app, 720), update(app, 1080)]);
  assert.deepEqual(app.rows().map(r => r.height), [1080]);
  const saved = plain(vm.runInContext("Object.fromEntries(media)", app.bg.context));
  const restarted = setup({ api: { "storage.session.get": async () => ({ media: saved }) } });
  await settled();
  assert.deepEqual(restarted.rows().map(r => r.height), [1080]);
  await update(restarted, 480);
  assert.deepEqual(restarted.rows().map(r => r.height), [480]);
  assert.equal((await restarted.bg.context.downloadMedia(tab.id, app.rows()[0].key)).ok, false);
});

test("an ordinary language preference never picks the higher-bitrate DASH commentary, including older desktops", async () => {
  const body = '<MPD mediaPresentationDuration="PT8S"><Period>' +
    '<AdaptationSet mimeType="video/mp4"><Representation height="720" bandwidth="800000"/></AdaptationSet>' +
    ["commentary", "main", "description"].map((role, index) =>
      '<AdaptationSet mimeType="audio/mp4" lang="en"><Role value="' + role + '"/>' +
      '<Representation codecs="mp4a" bandwidth="' + [192000, 128000, 256000][index] + '"/></AdaptationSet>').join("") +
    '</Period></MPD>';
  for (const [langs, role, rate] of [[[], "main", 128000], [["en"], "main", 128000],
    [["en:commentary"], "commentary", 192000], [["en:description"], "description", 256000]]) {
    const { items, sent } = await playerMenu(body, 2026122502, langs);
    assert.equal(items[0]?.size, 800000 + rate);
    assert.equal(sent?.url, "https://cdn.example.org/lesson.mpd#height=720&audio=en:" + role);
    assert.equal(sent?.media.estimate, items[0].size);
  }
  const plain = await playerMenu(body.replace('<Role value="main"/>', ""), 2026122908, ["en"]);
  assert.equal(plain.items[0]?.size, 928000);
  assert.match(plain.sent.url, /&audio=en:$/);
  const regional = await playerMenu(body.replace('lang="en"><Role value="main"', 'lang="en-GB"><Role value="main"'), 2026122908, ["en"]);
  assert.equal(regional.items[0]?.size, 928000);
  assert.match(regional.sent.url, /&audio=en-GB:main$/i);
});

test("an invalid ASX player document is never itself a video row", async () => {
  const app = setup();
  for (const file of ["list.asx", "list.xml"]) {
    app.headers("https://cdn.example.org/" + file, "video/x-ms-asf");
  }
  await settled();
  assert.deepEqual(app.rows(), []);
});

test("Check accepts a whole 206, rejects broken ranges and refuses text wearing a video MIME type", async () => {
  const body = Buffer.concat([media.ftyp(), media.box("moov", media.videoTrack(), media.audioTrack()),
    media.box("mdat", Buffer.alloc(675000))]);
  const full = "bytes 0-" + (body.length - 1) + "/" + body.length;
  const asset = file + "?token=private";
  const cases = [
    [206, body, full, null],
    [206, body, "", /part/],
    [206, body, "bytes 0-8191/" + body.length, /part/],
    [206, body, "bytes 8-" + (body.length - 1) + "/" + body.length, /part/],
    [206, body, "bytes 0-123/*", /part/],
    [206, body, full, /part/, { "content-length": "5" }],
    [206, body, full, /part/, { "content-encoding": "gzip" }],
    [206, body.subarray(0, 8000), full, /complete/, { "content-length": String(body.length) }],
    [200, "Your video link is no longer active. Please try again.", "", /expired/],
    [200, Buffer.alloc(675000, 65), "", /complete/],
    [200, "abcdftypthis is not a movie", "", /complete/],
    [200, "<html>Login</html>", "", /sign in/i],
    [401, "private", "", /sign in/i],
    [403, "private", "", /permission/],
    [404, "private", "", /not found/],
    [410, "private", "", /expired/],
    [429, "private", "", /120 seconds/, { "retry-after": "120" }],
    [503, "private", "", /server/],
    [0, null, "", /connection/],
  ];
  for (const [status, data, range, error, extra] of cases) {
    const { handle, rows, reads, downloads } = setup({
      api: { "tabs.sendMessage": async () => ({ page, hints: [{ url: asset, kind: "file", mime: "video/mp4" }] }) },
      fetch: async () => {
        if (!status) throw Error("private");
        return new Response(data, { status, headers: { "content-type": "video/mp4", "content-length": String(data.length),
          ...(range && { "content-range": range }), ...extra } });
      },
    });
    const result = await handle({ type: "check-page-video", key: "page:" + asset, page, tabId: tab.id }, {});
    assert.equal(result.ok, !error, status + " " + range);
    if (error) {
      assert.match(result.error, error);
      assert.doesNotMatch(result.error, /token|private|https:/);
      assert.deepEqual(rows(), []);
      assert.equal((await handle({ type: "download-media", tabId: tab.id, key: asset }, {})).ok, false);
    } else {
      assert.equal(rows()[0].size, body.length);
      assert.equal(rows()[0].height, 720);
    }
    assert.deepEqual(reads, [asset]);
    assert.deepEqual(downloads, []);
  }
});

test("toolbar scans return actionable counts, deduplicate only identified renewals and never request a thumbnail", async () => {
  const player = new Video({});
  const meta = (src, title) => jsonLD({ "@type": "VideoObject", name: title, contentUrl: src,
    thumbnailUrl: "https://image.example/picture.jpg?secret=1", height: 1080 });
  const ui = await panel({ videos: [player], metadata: [
    meta(file + "?id=23&sig=fresh", "Lecture 23"), meta(file + "?id=23&sig=old", "Old"),
    meta(file + "?id=24&sig=other", "Lecture 24"), meta(file + "?sig=one", "Opaque one"),
    meta(file + "?sig=two", "https://example.org?token=secret"),
  ] });
  const { handle, reads } = setup({ api: { "tabs.sendMessage": async (_, msg) => {
    if (msg.type === "klippo-page-videos") return new Promise(resolve => ui.receive(msg, {}, resolve));
  } } });
  const scan = () => handle({ type: "page-suggestions", tabId: tab.id }, {});
  const result = await scan();
  assert.equal(result.items.length, 4);
  assert.equal(result.items[0].title, "Lecture 23");
  assert.equal(result.items[0].height, 1080);
  assert.equal(result.items.at(-1).title, undefined);
  assert.doesNotMatch(JSON.stringify(result), /secret|sig=old/);
  assert.equal(result.diagnostics.players, 1);
  assert.equal(result.diagnostics.blob, 1);
  player.mediaKeys = {};
  const blocked = await scan();
  assert.equal(blocked.diagnostics.protected, 1);
  assert.equal(blocked.items.length, 0);
  assert.deepEqual(reads, []);
});

test("a checked playlist and its recently created children cannot follow an immediate tab navigation", async () => {
  const { bg, handle, rows, downloads } = setup({
    api: { "tabs.sendMessage": async () => ({ page, hints: [{ url: master, kind: "hls", mime: hlsMime }] }) },
    fetch: async () => response(master, hls),
  });
  const check = await handle({ type: "check-page-video", tabId: tab.id, key: "page:" + master, page }, {});
  assert.equal(check.ok, true);
  assert.equal(rows().length, 2);
  for (const f of bg.listeners["tabs.onUpdated"]) f(tab.id, { url: page.replace("1?", "2?") });
  await settled();
  assert.deepEqual(rows(), []);
  assert.equal((await bg.context.downloadMedia(tab.id, check.items[0].key)).ok, false);
  assert.deepEqual(downloads, []);
});

test("the thin video bar offers one audio selector per group and keeps the selection across quality updates", async () => {
  const p = player();
  const tracks = [
    { label: "English", id: "group-en", selected: true, text: "720p · ~2 MB" },
    { label: "Tamil", id: "group-ta", text: "720p · ~3 MB" },
  ];
  const hd = { ...item(master), tracks };
  const ui = await panel({ players: [p], items: [hd], handle: () => ({ ok: true }) });
  ui.hover();
  ui.main.fire("click");
  assert.deepEqual(ui.downloads(), []);
  const select = ui.rows()[0].querySelector("select");
  assert.equal(select.value, "group-en");
  select.value = "group-ta";
  select.fire("change");
  ui.update([hd, { ...hd, masterUrl: master, key: "sd" }]);
  assert.equal(ui.rows().filter(r => r.localName === "label").length, 1);
  assert.equal(ui.rows()[0].querySelector("select").value, "group-ta");
  assert.equal(ui.rows()[1].children[0].textContent, "720p · ~3 MB");
  assert.deepEqual(ui.downloads(), []);
  ui.rows()[1].fire("click");
  await settled();
  assert.equal(ui.messages.find(m => m.type === "download-media").audioId, "group-ta");
});

test("old browser responses expire on lesson change without breaking new requests or hash anchors", async () => {
  const { bg, fire, rows, headers } = setup();
  const next = page.replace("1?", "2?");
  const visit = async url => {
    for (const f of bg.listeners["tabs.onUpdated"]) f(tab.id, { url });
    await settled();
  };
  const request = requestId => ({ tabId: tab.id, frameId: 0, type: "media", method: "GET", url: file, requestId });
  await visit(page);
  fire("onBeforeRequest", request("previous"));
  await visit(next);
  headers(file, "video/mp4", request("previous"));
  fire("onCompleted", request("previous"));
  await settled();
  assert.deepEqual(rows(), []);
  fire("onBeforeRequest", request("current"));
  await visit(next + "#overview");
  headers(file, "video/mp4", { ...request("current"), documentUrl: next });
  fire("onCompleted", request("current"));
  await settled();
  assert.equal(rows()[0].url, file);
  assert.equal(bg.get("mediaRequests").size, 0);
  fire("onBeforeRequest", request("cancelled"));
  fire("onErrorOccurred", request("cancelled"));
  assert.equal(bg.get("mediaRequests").size, 0);
});

test("a live manifest refresh keeps identical soundtrack choices and invalidates a different mix", async () => {
  for (const kind of ["hls", "dash"]) {
    const { handle, rows, downloads } = setup();
    const url = "https://cdn.example.org/show." + (kind === "hls" ? "m3u8" : "mpd");
    const text = kind === "hls" ? '#EXTM3U\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="g",LANGUAGE="en",NAME="English",DEFAULT=YES,URI="en.m3u8"\n' +
        '#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="g",LANGUAGE="ta",NAME="Tamil",URI="ta.m3u8"\n' +
        '#EXT-X-STREAM-INF:RESOLUTION=1280x720,AUDIO="g",BANDWIDTH=800000\nhigh.m3u8\n' :
      '<MPD mediaPresentationDuration="PT10S"><Period><AdaptationSet mimeType="video/mp4"><Representation height="720" bandwidth="800000"/></AdaptationSet>' +
      '<AdaptationSet mimeType="audio/mp4" lang="en"><Representation bandwidth="64000"/></AdaptationSet>' +
      '<AdaptationSet mimeType="audio/mp4" lang="ta"><Representation bandwidth="128000"/></AdaptationSet></Period></MPD>';
    const refresh = async text => {
      assert.equal((await handle({ type: "player-playlist", observed: true, url, text })).ok, true);
      return rows().find(t => t.tracks);
    };
    const original = await refresh(text);
    const same = await refresh(text.replace("800000", "850000"));
    assert.equal(same.tracks[1].id, original.tracks[1].id);
    const changed = await refresh(text.replace('"ta"', '"fr"'));
    assert.notEqual(changed.tracks[1].id, original.tracks[1].id);
    const result = await handle({ type: "download-media", key: same.key, audioId: same.tracks[1].id });
    assert.equal(result.ok, false);
    assert.match(result.error, /audio tracks changed/);
    assert.deepEqual(downloads, []);
  }
});

test("a short response without Content-Length cannot pass as a large MP4 or race a download", async () => {
  for (const data of [
    "Your video link is no longer active. Please try again.",
    "abcdmdatThis is text, not a movie.",
    Buffer.concat([media.ftyp(), Buffer.from("abcdmdattruncated")]),
  ]) {
    const make = () => setup({
      api: { "tabs.sendMessage": async () => ({ page, hints: [{ url: file, mime: "video/mp4", kind: "file" }] }) },
      fetch: async () => new Response(data, { headers: { "content-type": "video/mp4" } }),
    });
    const hint = make();
    const check = await hint.handle({ type: "check-page-video", tabId: tab.id, page, key: "page:" + file }, {});
    assert.equal(check.ok, false);
    assert.deepEqual(hint.rows(), []);
    const direct = make();
    await direct.handle({ type: "element-media", url: file, mime: "video/mp4", pageUrl: page });
    const send = await direct.handle({ type: "download-media", key: file });
    assert.equal(send.ok, false);
    assert.match(send.error, /refresh/i);
    assert.deepEqual(direct.reads, [file]);
    assert.deepEqual(direct.downloads, []);
  }
});
