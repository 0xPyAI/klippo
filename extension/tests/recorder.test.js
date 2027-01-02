"use strict";
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const vm = require("node:vm");
const path = require("node:path");
const { dir } = require("./panel");
const code = ["recording.js", "recorder.js"].map(name => fs.readFileSync(path.join(dir, name), "utf8")).join("\n");
const html = fs.readFileSync(path.join(dir, "recorder.html"), "utf8");
const settle = () => new Promise(resolve => setImmediate(resolve));

class Events {
  constructor() { this.handlers = {}; }
  addEventListener(name, fn) { this.handlers[name] = fn; }
  fire(name, event) { return this.handlers[name]?.(event); }
}
class Track extends Events {
  constructor(kind, displaySurface) {
    super();
    this.kind = kind;
    this.readyState = "live";
    this.getSettings = () => ({ displaySurface });
  }
  stop() { this.readyState = "ended"; }
  end() { this.stop(); this.fire("ended"); }
}

function fixture({ surface = "browser", audio = true, noSupport = false, failPicker, failStart, empty = false,
  choose, confirm = true, state = "in_progress", failSave = false, picker, temporary, search = "", sendMessage } = {}) {
  const elements = Object.fromEntries([...html.matchAll(/\bid="([^"]+)"/g)].map(m => [m[1], new Events()]));
  const window = new Events();
  window.top = window;
  window.showSaveFilePicker = picker;
  window.confirm = () => confirm;
  const document = { getElementById: id => elements[id], body: { dataset: {} } };
  elements.audio.checked = true;
  let now = 0, next = 0, change, tick;
  const video = new Track("video", surface);
  const sound = new Track("audio");
  const tracks = audio ? [video, sound] : [video];
  const stream = {
    getVideoTracks: () => [video], getAudioTracks: () => tracks.filter(t => t.kind === "audio"),
    getTracks: () => tracks, removeTrack(t) { tracks.splice(tracks.indexOf(t), 1); },
  };
  const pickers = [], downloads = [], blobs = [], revoked = [], encoders = [], messages = [];
  let receive;
  const browser = {
    runtime: {
      async sendMessage(msg) { messages.push(msg); return sendMessage ? sendMessage(msg) : { ok: true }; },
      onMessage: { addListener(fn) { receive = fn; } },
    },
    downloads: {
    async download(options) {
      downloads.push(options);
      if (failSave && downloads.length === 1) throw Error("dialog canceled");
      return 7;
    },
    search: async () => [{ id: 7, state }],
    onChanged: { addListener(fn) { change = status => fn({ id: 7, state: { current: status } }); } },
  } };
  class MediaRecorder {
    constructor(stream, options) {
      Object.assign(this, { stream, options, state: "inactive" });
      encoders.push(this);
    }
    static isTypeSupported(t) { return t.startsWith("video/webm"); }
    start(interval) {
      if (failStart) throw Error("no encoder");
      this.interval = interval;
      this.state = "recording";
    }
    pause() { this.state = "paused"; }
    resume() { this.state = "recording"; }
    data(data) { this.ondataavailable?.({ data }); }
    stop() {
      this.state = "inactive";
      queueMicrotask(() => {
        if (!empty) this.data(new Blob(["last"]));
        this.onstop?.();
      });
    }
  }
  const navigator = noSupport ? {} : { mediaDevices: { async getDisplayMedia(options) {
    pickers.push(options);
    if (failPicker) throw { name: failPicker };
    return choose ? choose(stream) : stream;
  } } };
  if (temporary) navigator.storage = temporary;
  vm.runInNewContext(code, {
    location: { protocol: "chrome-extension:", search }, crypto: require("node:crypto").webcrypto, navigator, window, document, browser, Blob, MediaRecorder, KlippoMediaHead: require(path.join(dir, "media_head.js")), performance: { now: () => now },
    setInterval(fn) { tick = fn; return ++next; }, clearInterval() { tick = null; },
    URL: { createObjectURL(file) { blobs.push(file); return "blob:" + blobs.length; }, revokeObjectURL(id) { revoked.push(id); } },
    URLSearchParams,
  });
  return {
    elements, video, sound, encoders, pickers, downloads, window, blobs, revoked, messages,
    state: () => document.body.dataset.state, click: id => elements[id].fire("click"),
    change: status => change(status), advance(ms) { now += ms; tick?.(); },
    target(tabId) { receive?.({ type: "klippo-recorder-target", tabId }); },
    assist: () => messages.filter(m => m.type === "klippo-drm-assist"),
    async start() { await this.click("choose"); await this.click("start"); },
  };
}

test("chooser needs a click, preview needs a second click, pauses exclude time, and the final chunk survives Stop", async () => {
  const f = fixture();
  assert.equal(f.state(), "idle");
  assert.equal(f.pickers.length, 0);
  await f.click("choose");
  assert.equal(f.state(), "ready");
  assert.equal(f.encoders.length, 0);
  assert.equal(f.pickers[0].audio, true);
  assert.equal(f.pickers[0].video.displaySurface, "browser");
  assert.equal(f.pickers[0].systemAudio, "exclude");
  assert.equal(f.pickers[0].surfaceSwitching, "exclude");
  assert.equal(f.elements.preview.muted, true);
  f.click("start");
  f.click("start");
  assert.equal(f.encoders.length, 1);
  const [encoder] = f.encoders;
  assert.match(encoder.options.mimeType, /opus/);
  assert.equal(encoder.interval, 1000);
  encoder.data(new Blob(["first"]));
  f.advance(3000);
  f.click("pause");
  f.advance(5000);
  assert.equal(f.elements.time.textContent, "00:00:03");
  assert.equal(encoder.state, "paused");
  f.click("pause");
  f.advance(2000);
  f.click("stop");
  await settle();
  assert.equal(f.elements.time.textContent, "00:00:05");
  assert.equal(f.video.readyState, "ended");
  assert.equal(f.sound.readyState, "ended");
  assert.equal(f.elements.preview.srcObject, null);
  assert.equal(f.state(), "saving");
  assert.equal(f.downloads.length, 1);
  assert.equal(f.downloads[0].saveAs, true);
  assert.match(f.downloads[0].filename, /^Klippo [\d-]+ UTC\.webm$/);
  assert.equal(await f.blobs[0].text(), "firstlast");
  assert.equal(f.revoked.length, 0);
  f.change("complete");
  assert.equal(f.state(), "saved");
  assert.deepEqual(f.revoked, ["blob:1"]);
});

test("unsupported browsers, window or monitor, missing audio and denied grants cannot start recording", async () => {
  for (const opts of [{ noSupport: true }, { surface: "window" }, { surface: "monitor" }, { surface: "" },
    { audio: false }, { failPicker: "NotAllowedError" }, { failPicker: "AbortError" }, { failPicker: "Error" }]) {
    const f = fixture(opts);
    await f.start();
    assert.equal(f.state(), opts.noSupport ? "unavailable" : "idle");
    assert.equal(f.encoders.length, 0);
    assert.equal(f.downloads.length, 0);
    if (!opts.noSupport && !opts.failPicker) assert.equal(f.video.readyState, "ended");
    if (opts.audio === false) assert.match(f.elements.message.textContent, /No tab audio/);
  }
});

test("deliberately silent mode drops any audio before preview and encoder start", async () => {
  const f = fixture();
  f.elements.audio.checked = false;
  f.elements.audio.fire("change");
  await f.start();
  assert.equal(f.pickers[0].audio, false);
  assert.equal(f.sound.readyState, "ended");
  assert.equal(f.encoders[0].stream.getAudioTracks().length, 0);
  assert.doesNotMatch(f.encoders[0].options.mimeType, /opus/);
  f.video.end();
  await settle();
  assert.equal(f.downloads.length, 1);
});

test("audio loss, browser stop, encoder failure and size cap stop once and keep collected data", async () => {
  for (const reason of ["audio", "browser", "error", "limit"]) {
    const f = fixture({ state: "complete" });
    await f.start();
    const [encoder] = f.encoders;
    if (reason === "audio") f.sound.end();
    if (reason === "browser") f.video.end();
    if (reason === "error") encoder.onerror();
    if (reason === "limit") encoder.data({ size: 512 * 1024 * 1024 });
    f.click("stop");
    await settle();
    assert.equal(f.downloads.length, 1);
    assert.equal(f.state(), "saved");
    assert.equal(f.video.readyState, "ended");
    assert.equal(f.sound.readyState, "ended");
    assert.equal(f.revoked.length, 1);
  }
});

test("an interrupted or canceled download remains retryable until the new download completes", async () => {
  for (const failSave of [true, false]) {
    const f = fixture({ failSave });
    await f.start();
    f.click("stop");
    await settle();
    if (!failSave) f.change("interrupted");
    assert.equal(f.state(), "retry");
    f.click("save");
    await settle();
    assert.equal(f.blobs[0], f.blobs[1]);
    assert.deepEqual(f.revoked, ["blob:1"]);
    f.change("complete");
    assert.equal(f.state(), "saved");
    assert.deepEqual(f.revoked, ["blob:1", "blob:2"]);
  }
});

test("discard, page exit, failed start and a zero-frame session save nothing", async () => {
  for (const mode of ["preview", "discard", "close", "fail", "empty"]) {
    const f = fixture({ failStart: mode === "fail", empty: mode === "empty" });
    await f.click("choose");
    if (mode !== "preview") f.click("start");
    if (mode === "close") f.window.fire("pagehide");
    else if (mode === "empty") f.click("stop");
    else f.click("discard");
    await settle();
    assert.equal(f.video.readyState, "ended");
    assert.equal(f.sound.readyState, "ended");
    assert.equal(f.downloads.length, 0);
    assert.equal(f.state(), "idle");
  }
});

test("a grant returned after leaving is immediately released, including its audio", async () => {
  let resolve;
  const f = fixture({ choose: stream => new Promise(done => { resolve = () => done(stream); }) });
  const first = f.click("choose");
  await f.click("choose");
  assert.equal(f.pickers.length, 1);
  f.window.fire("pagehide");
  resolve();
  await first;
  assert.equal(f.state(), "idle");
  assert.equal(f.video.readyState, "ended");
  assert.equal(f.sound.readyState, "ended");
  assert.equal(f.downloads.length, 0);
});

test("WebM duration is inserted once into a streaming header, preserving media bytes and existing durations", async () => {
  const { recordingDuration, webmDetails } = require(path.join(dir, "media_head.js"));
  const original = Buffer.from("1a45dfa3801853806701ffffffffffffff1549a966872ad7b1830f42401f43b6758180", "hex");
  const file = new Blob([original], { type: "video/webm" });
  const updated = await recordingDuration(file, 5220);
  assert.equal(updated.size, file.size + 11);
  const bytes = new Uint8Array(await updated.arrayBuffer());
  assert.equal(webmDetails(bytes).duration, 5.22);
  assert.deepEqual(Buffer.from(bytes.slice(-6)), original.subarray(-6));
  assert.equal(await recordingDuration(updated, 9000), updated);
  for (const raw of ["", "00000000", "1a45dfa38018538067811549a96680", "1a45dfa38018538067ff1549a96681",
    "1a45dfa38018538067ff114d9b7480", "1a45dfa38018538067ff1549a96682bf80"]) {
    const invalid = new Blob([Buffer.from(raw, "hex")]);
    assert.equal(await recordingDuration(invalid, 5000), invalid);
  }
});

function filePicker({ cancel, fail, stalled, late } = {}) {
  let flush;
  const result = { bytes: 0, writes: [], opened: 0, closed: 0, aborted: 0, release() { flush?.(); } };
  const writer = {
    async write(chunk) {
      if (fail === "write") throw Error("disk full");
      if (stalled && !result.writes.length) await new Promise(done => { flush = done; });
      if (chunk.type === "write") {
        assert.equal(chunk.position, 0);
        result.patch = chunk.data;
      } else {
        result.writes.push(chunk);
        result.bytes += chunk.size;
      }
    },
    async close() { if (fail === "close") throw Error("failed to close"); result.closed++; },
    async abort() { result.aborted++; },
  };
  result.handle = {
    async createWritable(options) {
      assert.equal(options.mode, "exclusive");
      return writer;
    },
    async getFile() { return new Blob(result.writes); },
  };
  result.picker = async options => {
    result.opened++;
    assert.match(options.suggestedName, /\.webm$/);
    if (cancel) throw { name: "AbortError" };
    if (late) await new Promise(done => { flush = done; });
    return result.handle;
  };
  return result;
}

test("disk mode passes 512 MiB with ordered writes, no duplicate download and only a small WebM header patch", async () => {
  const disk = filePicker();
  const f = fixture(disk);
  assert.equal(f.elements.diskOption.hidden, false);
  f.elements.disk.checked = true;
  await f.click("choose");
  assert.equal(disk.opened, 0);
  await f.click("start");
  const rec = f.encoders[0];
  const head = Buffer.from("1a45dfa3801853806701ffffffffffffff1549a966872ad7b1830f42401f43b6758180", "hex");
  rec.data(new Blob([head]));
  const chunk = new Blob([new Uint8Array(4 * 1024 * 1024)]);
  for (let i = 0; i < 130; i++) {
    rec.data(chunk);
    await settle();
    assert.equal(f.state(), "recording");
  }
  f.advance(25000);
  f.click("stop");
  await settle();
  assert.equal(disk.opened, 1);
  assert.equal(disk.closed, 1);
  assert.equal(disk.aborted, 0);
  assert.equal(disk.bytes, 520 * 1024 * 1024 + head.length + 11 + 4);
  assert.equal(await disk.writes.at(-1).text(), "last");
  const patched = new Uint8Array(await disk.patch.arrayBuffer());
  assert.equal(require(path.join(dir, "media_head.js")).webmDetails(patched).duration, 25);
  assert.equal(f.state(), "saved");
  assert.equal(f.downloads.length, 0);
  assert.equal(f.blobs.length, 0);
});

test("a canceled picker stays in preview, leaving mid-picker or discarding aborts the file", async () => {
  const canceled = filePicker({ cancel: true });
  const preview = fixture(canceled);
  preview.elements.disk.checked = true;
  await preview.start();
  assert.equal(preview.state(), "ready");
  assert.equal(preview.encoders.length, 0);
  assert.equal(preview.video.readyState, "live");
  preview.click("discard");
  for (const late of [false, true]) {
    const disk = filePicker({ late });
    const f = fixture(disk);
    f.elements.disk.checked = true;
    await f.click("choose");
    const started = f.click("start");
    if (late) {
      f.window.fire("pagehide");
      disk.release();
    } else {
      await started;
      f.click("discard");
    }
    await started;
    await settle();
    assert.equal(f.state(), "idle");
    assert.equal(f.video.readyState, "ended");
    assert.equal(disk.closed, 0);
    assert.equal(disk.aborted, 1);
    assert.equal(f.downloads.length, 0);
  }
});

test("failed disk writes and close never claim success or attempt a second save", async () => {
  for (const fail of ["write", "close"]) {
    const disk = filePicker({ fail });
    const f = fixture(disk);
    f.elements.disk.checked = true;
    await f.start();
    f.encoders[0].data(new Blob(["one"]));
    if (fail === "close") f.click("stop");
    await settle();
    assert.equal(f.state(), "idle");
    assert.equal(disk.aborted, 1);
    assert.equal(f.video.readyState, "ended");
    assert.equal(f.downloads.length, 0);
    assert.match(f.elements.message.textContent, /not saved/);
  }
});

test("slow disk stops at a bounded backlog, drains each chunk and closes exactly once", async () => {
  const disk = filePicker({ stalled: true });
  const f = fixture(disk);
  f.elements.disk.checked = true;
  await f.start();
  const chunk = new Blob([new Uint8Array(4 * 1024 * 1024)]);
  for (let i = 0; i < 9; i++) f.encoders[0].data(chunk);
  await settle();
  assert.equal(f.state(), "saving");
  assert.equal(disk.closed, 0);
  disk.release();
  await settle();
  assert.equal(disk.bytes, 36 * 1024 * 1024 + 4);
  assert.equal(disk.closed, 1);
  assert.equal(f.state(), "saved");
  assert.match(f.elements.message.textContent, /fell behind/);
});

test("DRM capture assist targets the source tab while sharing and is released when recording ends", async () => {
  const f = fixture({ search: "?tab=42", state: "complete" });
  assert.deepEqual(f.assist(), []);
  await f.click("choose");
  assert.equal(f.state(), "ready");
  assert.deepEqual(f.assist().map(m => [m.tabId, m.on]), [[42, true]]);
  f.click("discard");
  await settle();
  assert.deepEqual(f.assist().map(m => [m.tabId, m.on]), [[42, true], [42, false]]);

  const recorded = fixture({ search: "?tab=7", state: "complete" });
  await recorded.start();
  recorded.click("stop");
  await settle();
  assert.equal(recorded.state(), "saved");
  assert.deepEqual(recorded.assist().map(m => [m.tabId, m.on]), [[7, true], [7, false]]);

  const closed = fixture({ search: "?tab=9" });
  await closed.click("choose");
  closed.window.fire("pagehide");
  assert.deepEqual(closed.assist().map(m => [m.tabId, m.on]), [[9, true], [9, false]]);

  // Opening the recorder without a tab, or on an invalid tab, sends no assist.
  for (const search of ["", "?tab=0", "?tab=abc"]) {
    const none = fixture({ search });
    await none.click("choose");
    assert.deepEqual(none.assist(), []);
    none.click("discard");
  }

  // A later popup updates the target while no recording is active but never
  // while one is running.
  const idle = fixture();
  idle.target(55);
  await idle.click("choose");
  assert.deepEqual(idle.assist().map(m => [m.tabId, m.on]), [[55, true]]);
  idle.click("discard");
  await settle();

  const busy = fixture({ search: "?tab=11" });
  await busy.start();
  busy.target(12);
  busy.click("discard");
  await settle();
  assert.deepEqual(busy.assist().map(m => [m.tabId, m.on]), [[11, true], [11, false]]);
});

test("temporary extension storage survives a canceled save and is removed after successful retry", async () => {
  const disk = filePicker();
  let name;
  const removed = [];
  const temporary = { async getDirectory() { return { async getDirectoryHandle() {
    return { async getFileHandle(key) { name = key; return disk.handle; }, async removeEntry(key) { removed.push(key); } };
  } }; } };
  const f = fixture({ temporary, failSave: true });
  f.elements.disk.checked = true;
  await f.start();
  f.encoders[0].data(new Blob(["first"]));
  f.click("stop");
  await settle();
  assert.equal(f.state(), "retry");
  assert.equal(await f.blobs[0].text(), "firstlast");
  assert.deepEqual(removed, []);
  f.click("save");
  await settle();
  f.change("complete");
  await settle();
  assert.equal(f.state(), "saved");
  assert.match(name, /^session-.*\.webm$/);
  assert.deepEqual(removed, [name]);
});
