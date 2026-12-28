"use strict";
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { EXTENSION, loadBackground } = require("./harness");
const { server } = require("./media");

const dir = process.env.KLIPPO_BACKGROUND ? path.dirname(process.env.KLIPPO_BACKGROUND) : path.join(EXTENSION, "chromium");
const script = fs.readFileSync(path.join(dir, "content.js"), "utf8");
const page = "https://lessons.example.org/course/video/1?start";
const master = "https://cdn.example.org/temporary%2Bpath/lesson/playlist.m3u8?sig=a%2Bb&seq=7";
const other = "https://cdn.example.org/second/playlist.m3u8";
const item = url => ({ url, key: url, type: "m3u8", kind: "hls", text: "HLS" });

// Minimal DOM for the real content script. The two live collections are
// separate, and native events inside a shadow root stay inside that root.
class Element {
  constructor(name) {
    this.localName = name;
    this.tagName = name.toUpperCase();
    this.children = [];
    this.listeners = {};
    this.classList = { toggle() {} };
    this.style = {
      setProperty(k, v) { this[k] = v; },
      getPropertyValue(k) { return this[k]; },
    };
  }
  append(...children) { this.children.push(...children); }
  replaceChildren(...children) { this.children = children; }
  attachShadow() {
    this.shadowRoot = new Element("root");
    this.shadowRoot.host = this;
    return this.shadowRoot;
  }
  setAttribute(k, v) { this[k] = v; }
  getAttribute(k) { return this[k] ?? null; }
  removeAttribute(k) { delete this[k]; }
  addEventListener(type, handler) { (this.listeners[type] ||= []).push(handler); }
  fire(type, target = this, props) {
    for (const fn of this.listeners[type] || []) fn({ type, target, ...props });
  }
  focus() {}
}

class Video extends Element {
  constructor(root, left = 50) {
    super("video");
    this.getRootNode = () => root;
    this.getBoundingClientRect = () => ({ width: 640, height: 360, top: 60, bottom: 420, left, right: left + 640 });
    this.baseURI = page;
    this.paused = this.isConnected = true;
    this.readyState = 4;
    this.currentSrc = "blob:https://lessons.example.org/local-video";
    this.querySelector = () => this.source;
  }
}

function player(src = master, left) {
  const host = new Element("hls-video");
  host.src = src;
  const root = host.attachShadow();
  const video = new Video(root, left);
  root.querySelector = selector => selector === "video" ? video : null;
  return { host, root, video };
}

async function panel({ players = [], videos = [], resources = [], items = [], config = {}, handle } = {}) {
  const document = new Element("document");
  const hosts = players.map(p => p.host);
  const messages = [], frames = [];
  let receive, bar;
  document.documentElement = new Element("html");
  document.createElement = name => {
    const el = new Element(name);
    if (name === "klippo-video-panel") bar = el;
    return el;
  };
  document.createElementNS = (_, name) => new Element(name);
  document.getElementsByTagName = tag => tag === "hls-video" ? hosts : videos;
  document.querySelectorAll = () => videos;
  const runtime = {
    id: "klippo",
    onMessage: { addListener(fn) { receive = fn; } },
    async sendMessage(m) {
      messages.push(m);
      if (m.type === "get-panel-config") return { panel: config };
      if (m.type === "get-media") return { items: await items };
      return handle?.(m);
    },
  };
  vm.runInNewContext(script, {
    document, window: new Element("window"), chrome: { runtime }, HTMLMediaElement: Video, URL,
    location: new URL(page), innerHeight: 900, innerWidth: 1600,
    requestAnimationFrame: fn => frames.push(fn), setTimeout() {},
    performance: { getEntriesByName: (name, type) => type === "resource" ? resources.filter(r => r.name === name) : [] },
  });
  await new Promise(resolve => setImmediate(resolve));
  const tick = () => frames.shift()?.();
  tick();
  const [buttons, menu] = bar.shadowRoot.children.find(el => el.className === "wrap").children;
  return {
    document, hosts, messages, tick,
    main: buttons.children[0], close: buttons.children[1], rows: () => menu.children.slice(1),
    visible: () => bar.style.display === "block",
    update(next) { receive({ type: "klippo-media", items: next }); tick(); },
    hover(x = 100) { document.fire("pointermove", document, { clientX: x, clientY: 100 }); tick(); },
    reports: () => messages.filter(m => m.type === "element-media").map(m => m.url),
    downloads: () => messages.filter(m => m.type === "download-media").map(m => m.key),
  };
}

test("a restored HLS lesson maps the blob player to its own qualities and sends the selected rendition", async () => {
  const net = server({
    [master]: "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=300000,RESOLUTION=640x360\n360p/video.m3u8\n" +
      "#EXT-X-STREAM-INF:BANDWIDTH=1200000,RESOLUTION=1280x720\n720p/video.m3u8\n",
  });
  const downloads = [];
  const bg = loadBackground({
    fetch: net.fetch,
    api: {
      "runtime.sendNativeMessage": async (_, msg) => {
        if (msg.action === "download") downloads.push(msg);
        return { status: "ok" };
      },
    },
  });
  const tab = { id: 7, url: page };
  const p = player();
  const ui = await panel({
    players: [p], resources: [{ name: master, initiatorType: "xmlhttprequest", responseStatus: 200 }],
    handle: msg => bg.context.handleMessage(msg, { tab }),
  });
  assert.deepEqual(ui.reports(), [master]);
  assert.equal(ui.visible(), false, "wait for a classified stream");
  const items = bg.context.visibleItems(tab.id);
  assert.equal(items.length, 2);
  assert.deepEqual(net.requests.map(r => r.url), [master]);
  ui.update([item(other), ...items]);
  assert.ok(ui.visible(), "ready, paused video gets a bar before the first hover");
  ui.main.fire("click");
  const hd = new URL("720p/video.m3u8", master).href;
  assert.deepEqual(ui.rows().map(r => r.streamKey), [hd, new URL("360p/video.m3u8", master).href]);
  ui.rows()[0].fire("click");
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(downloads.length, 1);
  assert.equal(downloads[0].url, hd);
  assert.equal(downloads[0].master_url, master);
  assert.equal(downloads[0].referer, page);
  assert.equal(downloads[0].media_type, "hls");
  assert.deepEqual(net.requests.map(r => r.url), [master], "no duplicate probes or segment downloads");
});

test("a player inserted after document_start shows on metadata and a non-composed play event", async () => {
  const ui = await panel();
  const p = player();
  p.video.readyState = 0;
  ui.hosts.push(p.host);
  ui.update([item(master)]);
  assert.equal(ui.visible(), false);
  p.video.readyState = 1;
  p.root.fire("loadedmetadata", p.video);
  ui.tick();
  assert.ok(ui.visible());
  for (let i = 0; i < 10; i++) ui.hover();
  assert.equal(p.root.listeners.play.length, 1);
  assert.equal(p.root.listeners.loadedmetadata.length, 1);
  p.root.fire("play", p.video);
  ui.document.fire("play", p.host);
  ui.tick();
  ui.main.fire("click");
  assert.deepEqual(ui.downloads(), [master]);
  assert.deepEqual(ui.reports(), [], "the network already supplied this playlist");
});

test("hover selects the right player, including a relative source or a nested source element", async () => {
  const relative = "../playlist.m3u8?token=a%2Fb+z#t=10";
  const first = player(relative), second = player("", 800);
  second.video.source = { src: other };
  const url = new URL(relative, page).href.split("#")[0];
  const ui = await panel({ players: [first, second], items: [item(other), item(url)] });
  ui.hover(900);
  ui.main.fire("click");
  ui.hover(70);
  ui.main.fire("click");
  assert.deepEqual(ui.downloads(), [other, url]);
  assert.deepEqual(ui.reports(), []);
  first.video.isConnected = false;
  ui.hosts.shift();
  ui.tick();
  assert.equal(ui.visible(), false);
});

test("reusing a dismissed player for the next lesson drops the previous stream", async () => {
  const p = player();
  const ui = await panel({ players: [p], items: [item(master)] });
  assert.ok(ui.visible());
  ui.close.fire("click");
  ui.hover();
  assert.equal(ui.visible(), false);
  p.host.src = other;
  ui.document.fire("loadedmetadata", p.host);
  ui.tick();
  assert.equal(ui.visible(), false, "the earlier playlist belongs to another lesson");
  ui.update([item(other)]);
  ui.hover();
  assert.ok(ui.visible());
  ui.main.fire("click");
  assert.deepEqual(ui.downloads(), [other]);
});

test("a missing, blocked or unobserved playlist never triggers a fetch or a download of unrelated media", async () => {
  for (const [src, type, status] of [
    [master, "fetch", 403], [other, "img", 200], [master], ["blob:https://example.org/local"],
    ["https://user:pass@cdn.example.org/playlist.m3u8", "fetch", 200], ["data:text/plain,test"], ["https://example.org/seg.ts", "video", 200],
  ]) {
    const p = player(src);
    const resources = type ? [{ name: src, initiatorType: type, responseStatus: status }] : [];
    const ui = await panel({ players: [p], resources, items: [item("https://example.org/unrelated.m3u8")] });
    ui.hover();
    ui.main.fire("click");
    assert.equal(ui.visible(), false);
    assert.deepEqual(ui.reports(), []);
    assert.deepEqual(ui.downloads(), []);
  }
});

test("protected HLS and panel settings cannot fall back to the component source", async () => {
  const protectedItem = { ...item(master), disabled: true, note: "DRM-protected" };
  for (const config of [{ protected: false }, { protected: true, types: ["mp4"] }, { protected: true, exceptions: ["lessons.example.org"] }]) {
    const ui = await panel({ players: [player()], items: [protectedItem, item(other)], config });
    ui.hover();
    assert.equal(ui.visible(), false);
    assert.deepEqual(ui.downloads(), []);
  }
  const p = player();
  p.video.mediaKeys = {};
  const ui = await panel({ players: [p], items: [item(master)], config: { protected: true }, resources: [{ name: master, initiatorType: "fetch" }] });
  assert.equal(ui.visible(), false);
  ui.update([protectedItem]);
  ui.hover();
  ui.main.fire("click");
  assert.ok(ui.visible());
  assert.ok(ui.rows()[0].disabled);
  assert.deepEqual(ui.downloads(), []);
  assert.deepEqual(ui.reports(), []);
});

test("an open menu cannot send a previous lesson after the player changes or attaches media keys", async () => {
  for (const change of [p => { p.host.src = other; }, p => { p.video.mediaKeys = {}; }, p => { p.video.isConnected = false; }]) {
    const p = player();
    const variants = [360, 720].map(height => ({ ...item(new URL(height + "p/video.m3u8", master).href), masterUrl: master }));
    const ui = await panel({ players: [p], items: variants });
    ui.main.fire("click");
    const row = ui.rows()[0];
    change(p);
    row.fire("click");
    assert.deepEqual(ui.downloads(), []);
  }
});

test("playlist responses before the player is mounted are usable without a second request", async () => {
  const net = server({ [master]: "#EXTM3U\n#EXTINF:4,\nseg.ts\n#EXT-X-ENDLIST\n" });
  const bg = loadBackground({ fetch: net.fetch });
  const response = (url, mime) => ({
    type: "xmlhttprequest", statusCode: 200, tabId: 7, url,
    responseHeaders: [{ name: "Content-Type", value: mime }],
  });
  const stream = bg.context.classify(response(master, "application/vnd.apple.mpegurl"));
  assert.equal(stream.kind, "hls");
  assert.equal(bg.context.classify(response(new URL("seg.ts", master).href, "video/mp2t")), null);
  await bg.context.addMedia(7, stream);
  await new Promise(resolve => setImmediate(resolve));
  const ui = await panel({ items: bg.context.visibleItems(7), resources: [{ name: master, initiatorType: "fetch" }] });
  const p = player();
  ui.hosts.push(p.host);
  ui.hover();
  assert.ok(ui.visible());
  assert.deepEqual(ui.reports(), []);
  assert.deepEqual(net.requests.map(r => r.url), [master]);
});

test("a late initial snapshot cannot erase a newer playlist or resurrect a cleared one", async () => {
  for (const show of [true, false]) {
    let resolve;
    const snapshot = new Promise(done => { resolve = done; });
    const ui = await panel({ players: [player()], items: snapshot });
    ui.update(show ? [item(master)] : []);
    resolve(show ? [] : [item(master)]);
    await new Promise(done => setImmediate(done));
    ui.hover();
    assert.equal(ui.visible(), show);
  }
});

test("a newer rejected playlist request rules out an older timing entry", async () => {
  const loaded = { name: master, initiatorType: "fetch", responseStatus: 200 };
  for (const change of [{ responseStatus: 403 }, { contentType: "text/html" }, { contentType: "application/problem+json" }]) {
    const ui = await panel({ players: [player()], resources: [loaded, { ...loaded, ...change }] });
    ui.hover();
    assert.deepEqual(ui.reports(), []);
  }
});

test("a sign-in page or API error is not a playlist even at an HLS or DASH URL", () => {
  const bg = loadBackground();
  const classify = (url, value) => bg.context.classify({
    url, tabId: 1, statusCode: 200, type: "xmlhttprequest", responseHeaders: [{ name: "Content-Type", value }],
  });
  const dash = "https://cdn.example.org/manifest.mpd";
  for (const mime of ["text/html; charset=utf-8", "application/xhtml+xml", "application/json", "application/problem+json"]) {
    assert.equal(classify(master, mime), null, mime);
    assert.equal(classify(dash, mime), null, mime);
  }
  assert.equal(classify(dash, "application/xml").kind, "dash");
  assert.equal(classify(master, "application/octet-stream").kind, "hls");
  assert.equal(classify("https://cdn.example.org/stream?type=M3U8_AUTO_720", "text/plain").kind, "hls");
});

test("ordinary videos retain the direct HTTP fallback, and closed roots stay untouched", async () => {
  const v = new Video({});
  v.currentSrc = "https://example.org/movie.mp4";
  const ui = await panel({ videos: [v], players: [{ host: new Element("hls-video") }] });
  ui.hover();
  assert.ok(ui.visible());
  ui.main.fire("click");
  assert.deepEqual(ui.reports(), [v.currentSrc]);
  assert.deepEqual(ui.downloads(), [v.currentSrc]);
});
