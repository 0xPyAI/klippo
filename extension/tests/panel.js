"use strict";
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { EXTENSION } = require("./harness");

const dir = process.env.KLIPPO_BACKGROUND ? path.dirname(process.env.KLIPPO_BACKGROUND) : path.join(EXTENSION, "chromium");
const manifest = JSON.parse(fs.readFileSync(path.join(dir, "manifest.json"), "utf8"));
const scripts = manifest.content_scripts.find(cs => cs.js.includes("content.js")).js;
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
    this.isConnected = true;
    this.classList = { toggle() {} };
    const props = {};
    this.style = {
      setProperty(k, v, priority) { props[k] = { value: String(v ?? ""), priority: priority || "" }; this[k] = String(v ?? ""); },
      getPropertyValue(k) { return props[k]?.value || ""; },
      getPropertyPriority(k) { return props[k]?.priority || ""; },
      removeProperty(k) { delete props[k]; delete this[k]; },
    };
  }
  append(...children) { this.children.push(...children); }
  querySelectorAll(selector) {
    if (selector === "*") return this.children;
    return this.children.filter(v => selector.includes(v.localName));
  }
  querySelector(selector) { return this.querySelectorAll(selector)[0] || null; }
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
  removeEventListener(type, handler) {
    this.listeners[type] = (this.listeners[type] || []).filter(fn => fn !== handler);
  }
  dispatchEvent(event) {
    const fields = { detail: event.detail, composedPath: () => [this] };
    this.fire(event.type, this, fields);
    if (event.bubbles) this.window?.fire(event.type, this, fields);
  }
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
    this.querySelectorAll = () => this.sources || (this.source ? [this.source] : []);
  }
}

function player(src = master, left, name = "hls-video") {
  const host = new Element(name);
  host.src = src;
  const root = host.attachShadow();
  const video = new Video(root, left);
  root.append(video);
  return { host, root, video };
}

async function panel({ players = [], videos = [], resources = [], items = [], config = {}, handle,
  globals = {}, dom, metadata = [], now,
  frameId = 0, url = page, referrer = "", start = "complete" } = {}) {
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
  document.elementsFromPoint = () => hosts;
  document.referrer = referrer;
  document.baseURI = url;
  document.readyState = start;
  document.getElementsByTagName = tag => tag === "video" ? videos : {
    get length() { return hosts.filter(h => h.localName === tag).length; },
    *[Symbol.iterator]() { yield* hosts.filter(h => h.localName === tag); },
  };
  document.querySelectorAll = selector => selector === "*" ? hosts.concat(videos)
    : selector.startsWith("script[") || selector.startsWith("meta[")
      ? metadata.filter(v => selector.startsWith(v.localName + "["))
      : hosts.concat(videos).filter(v => selector.includes(v.localName));
  const runtime = {
    id: "klippo",
    onMessage: { addListener(fn) { receive = fn; } },
    async sendMessage(m) {
      messages.push(m);
      if (m.type === "get-panel-config") return { panel: config };
      if (m.type === "get-media") return { items: await items, frameId };
      return handle?.(m);
    },
  };
  const window = new Element("window");
  window.top = frameId === 0 ? window : {};
  const observers = new WeakMap();
  class MutationObserver {
    constructor(fn) { this.fn = fn; }
    observe(root) { observers.set(root, this.fn); }
  }
  const context = vm.createContext({
    MutationObserver,
    setInterval() { return 1; }, clearInterval() {},
    ...globals, document, window, chrome: { runtime, dom }, HTMLMediaElement: Video, URL,
    location: new URL(url), innerHeight: 900, innerWidth: 1600,
    requestAnimationFrame: fn => frames.push(fn), setTimeout() {},
    performance: {
      now,
      getEntriesByName: (name, type) => type === "resource" ? resources.filter(r => r.name === name) : [],
      getEntriesByType: type => type === "resource" ? resources : [],
    },
  });
  for (const file of scripts) {
    vm.runInContext(fs.readFileSync(path.join(dir, file), "utf8"), context, { filename: file });
  }
  await new Promise(resolve => setImmediate(resolve));
  const tick = () => frames.shift()?.();
  tick();
  const [buttons, menu] = bar.shadowRoot.children.find(el => el.className === "wrap").children;
  return {
    document, hosts, messages, tick, window, receive,
    mount(el, parent = document) {
      if (parent === document) hosts.push(el);
      else parent.append(el);
      observers.get(parent)?.([{ addedNodes: [el] }]);
      tick();
    },
    main: buttons.children[0], close: buttons.children[1], record: buttons.children[2], rows: () => menu.children.slice(1),
    visible: () => bar.style.display === "block",
    update(next) { receive({ type: "klippo-media", items: next }); tick(); },
    hover(x = 100, hit = document, extra = {}) {
      const point = { clientX: x, clientY: 100, composedPath: () => [hit, document], ...extra };
      document.fire("pointerover", hit, point);
      document.fire("pointermove", hit, point);
      tick();
    },
    reports: () => messages.filter(m => m.type === "element-media").map(m => m.url),
    downloads: () => messages.filter(m => m.type === "download-media").map(m => m.key),
  };
}

module.exports = { Element, Video, item, master, other, page, panel, player, dir };
