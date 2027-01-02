"use strict";
const test = require("node:test");
const assert = require("node:assert/strict");
const { Element, Video, panel, item, master } = require("./panel");
const settle = () => new Promise(resolve => setImmediate(resolve));

function click(button, trusted = true) {
  button.fire("click", button, { isTrusted: trusted });
}

async function fixture({ audio = true, items = [item(master)], config, props, denied, picker, peers = [], globals, display, cropTarget = true } = {}) {
  const player = Object.assign(new Video({}), { paused: false }, props);
  const encoders = [], downloads = [], streams = [];
  const displayCalls = [], crops = [], displayTracks = [];
  let host, tick, now = 0;
  function track(kind) {
    return Object.assign(new Element("track"), { kind, readyState: "live", muted: false, stop() { this.readyState = "ended"; } });
  }
  player.captureStream = rate => {
    player.captureRate = rate;
    if (denied) throw Error("cross origin");
    const stream = new Element("stream");
    const tracks = [track("video")];
    if (audio) tracks.push(track("audio"));
    Object.assign(stream, { tracks,
      getTracks: () => tracks.slice(),
      getVideoTracks: () => tracks.filter(t => t.kind === "video"),
      getAudioTracks: () => tracks.filter(t => t.kind === "audio"),
      removeTrack(t) { tracks.splice(tracks.indexOf(t), 1); },
    });
    streams.push(stream);
    return stream;
  };
  let displayOptions = null;
  function makeDisplay() {
    const dVideo = Object.assign(track("video"), {
      getSettings: () => ({ displaySurface: displayOptions.surface === undefined ? "browser" : displayOptions.surface }),
      cropTo(target) {
        if (displayOptions.cropFail) return Promise.reject(Error("crop refused"));
        crops.push(target);
        return Promise.resolve();
      },
    });
    const dTracks = [dVideo];
    if (displayOptions.audio !== false) dTracks.push(track("audio"));
    displayTracks.push(...dTracks);
    return {
      getTracks: () => dTracks.slice(),
      getVideoTracks: () => dTracks.filter(t => t.kind === "video"),
      getAudioTracks: () => dTracks.filter(t => t.kind === "audio"),
      removeTrack(t) { const i = dTracks.indexOf(t); if (i >= 0) dTracks.splice(i, 1); },
      addEventListener() {},
    };
  }
  if (display !== undefined) displayOptions = display && typeof display === "object" ? display : {};
  class MediaRecorder {
    constructor(stream, options) {
      Object.assign(this, { stream, options, state: "inactive" });
      encoders.push(this);
    }
    static isTypeSupported(type) { return type.startsWith("video/webm"); }
    start() { this.state = "recording"; }
    pause() { this.state = "paused"; }
    resume() { this.state = "recording"; }
    stop() {
      this.state = "inactive";
      queueMicrotask(() => {
        this.ondataavailable({ data: new Blob(["tail"]) });
        this.onstop();
      });
    }
  }
  const drm = display === undefined ? {} : {
    navigator: { mediaDevices: { async getDisplayMedia(options) {
      displayCalls.push(options);
      if (displayOptions.fail) throw Object.assign(Error("no share"), { name: displayOptions.fail });
      return makeDisplay();
    } } },
    ...(cropTarget ? { CropTarget: { async fromElement(element) { return { element }; } } } : {}),
  };
  const ui = await panel({ globals: { ...drm, ...globals, Blob, MediaRecorder, setInterval(fn) { tick = fn; return 1; }, clearInterval() { tick = null; } },
    videos: player.tagName === "CANVAS" ? peers : [player, ...peers], items, config, now: () => now });
  ui.window.confirm = () => true;
  ui.window.showSaveFilePicker = picker;
  const create = ui.document.createElement;
  ui.document.createElement = name => {
    const el = create(name);
    el.remove = () => { el.isConnected = false; };
    if (name === "klippo-player-recorder") host = el;
    if (name === "a") el.click = () => downloads.push(el.href);
    return el;
  };
  ui.hover(100, player);
  const box = () => host?.shadowRoot?.children.find(el => el.className === "wrap capture");
  const action = i => box().children[3].children[i];
  return {
    player, ui, encoders, streams, downloads, displayCalls, crops, displayTracks,
    state: () => host?.isConnected ? box().getAttribute("data-state") : null,
    note: () => box().children[1].textContent,
    sound: () => box().children[2].children[0].children[0],
    disk: () => box().children[2].children[1].children[0],
    open: trusted => click(ui.record.hidden ? ui.main : ui.record, trusted),
    primary: trusted => click(action(2), trusted), pause: () => click(action(1)), dismiss: () => click(action(0)),
    advance(ms) { now += ms; tick?.(); },
  };
}

test("only trusted clicks can start the selected player, delayed initial track events are harmless", async () => {
  const f = await fixture();
  f.open(false);
  assert.equal(f.state(), null);
  f.open();
  f.primary(false);
  assert.equal(f.state(), "ready");
  assert.equal(f.streams.length, 0);
  f.primary();
  const [stream] = f.streams;
  const [encoder] = f.encoders;
  for (const track of stream.tracks) stream.fire("addtrack", stream, { track });
  assert.equal(f.state(), "recording");
  assert.match(encoder.options.mimeType, /opus/);
  encoder.ondataavailable({ data: new Blob(["head"]) });
  f.advance(1000);
  f.player.paused = true;
  f.player.fire("pause");
  assert.equal(f.state(), "paused");
  f.player.paused = false;
  f.player.fire("playing");
  assert.equal(f.state(), "recording");
  f.pause();
  f.player.fire("playing");
  assert.equal(f.state(), "paused", "a manual pause must not auto-resume");
  f.pause();
  f.primary();
  await settle();
  assert.equal(f.state(), "retry");
  f.primary();
  assert.equal(f.downloads.length, 2);
  assert.equal(f.downloads[0], f.downloads[1]);
  assert.equal(await (await fetch(f.downloads[0])).text(), "headtail");
  URL.revokeObjectURL(f.downloads[0]);
  assert.ok(stream.tracks.every(t => t.readyState === "ended"));
  assert.deepEqual(f.ui.downloads(), []);
  f.dismiss();
  assert.equal(f.state(), null);
});

test("a player with no download link can be recorded, missing audio requires an explicit silent choice", async () => {
  const f = await fixture({ items: [], audio: false });
  assert.equal(f.ui.visible(), true);
  assert.equal(f.ui.main.title, "Record this player");
  f.open();
  f.primary();
  assert.equal(f.state(), "ready");
  assert.match(f.note(), /No player audio/);
  assert.equal(f.encoders.length, 0);
  assert.ok(f.streams[0].tracks.every(track => track.readyState === "ended"));
  f.sound().checked = false;
  f.primary();
  assert.equal(f.state(), "recording");
  assert.doesNotMatch(f.encoders[0].options.mimeType, /opus/);
  f.dismiss();
  await settle();
  assert.equal(f.state(), null);
  assert.deepEqual(f.downloads, []);
});

test("device streams and excluded sites block recording, cross-origin denial doesn't share the tab", async () => {
  for (const opts of [{ props: { srcObject: {} } }, { config: { exceptions: ["lessons.example.org"] } }]) {
    const f = await fixture(opts);
    f.open();
    assert.equal(f.state(), null);
    assert.deepEqual(f.streams, []);
  }
  const denied = await fixture({ denied: true });
  denied.open();
  denied.primary();
  assert.equal(denied.state(), "ready");
  assert.match(denied.note(), /does not allow/);
  assert.equal(denied.encoders.length, 0);
});

test("protected playback records the player through tab capture and releases DRM capture assist", async () => {
  const f = await fixture({ props: { mediaKeys: { sessionId: "wv" } }, display: {}, items: [{ ...item(master), encrypted: true, disabled: true }] });
  assert.equal(f.ui.visible(), true);
  f.open();
  assert.equal(f.state(), "ready");
  assert.match(f.note(), /Protected playback.*tab/i);
  assert.equal(f.encoders.length, 0);
  f.primary();
  await settle();
  assert.equal(f.state(), "recording");
  assert.equal(f.displayCalls.length, 1);
  assert.equal(f.displayCalls[0].preferCurrentTab, true);
  assert.equal(f.displayCalls[0].audio, true);
  assert.equal(f.displayCalls[0].video.displaySurface, "browser");
  assert.equal(f.crops.length, 1);
  assert.equal(f.crops[0].element, f.player);
  assert.equal(f.player.style.getPropertyValue("filter"), "blur(0px)");
  assert.equal(f.player.style.getPropertyPriority("filter"), "important");
  const [encoder] = f.encoders;
  assert.equal(encoder.stream.getVideoTracks()[0], f.displayTracks[0]);
  assert.match(encoder.options.mimeType, /opus/);
  assert.match(f.note(), /DRM capture/);
  // A player that replaces its inline style does not lose the assist.
  f.player.style.setProperty("filter", "none");
  f.advance(500);
  assert.equal(f.player.style.getPropertyValue("filter"), "blur(0px)");
  // Protected playback is expected for a tab capture and must not end it.
  f.player.fire("encrypted");
  f.advance(500);
  assert.equal(f.state(), "recording");
  encoder.ondataavailable({ data: new Blob(["head"]) });
  f.primary();
  await settle();
  assert.equal(f.state(), "retry");
  assert.equal(f.downloads.length, 1);
  assert.equal(f.player.style.getPropertyValue("filter"), "");
  assert.ok(f.displayTracks.every(t => t.readyState === "ended"));
  f.dismiss();
  assert.equal(f.state(), null);
  URL.revokeObjectURL(f.downloads[0]);
});

test("protected playback with a MediaSource in srcObject records through the tab while device streams stay blocked", async () => {
  class MediaSource {}
  class MediaStream {}
  const source = new MediaSource();
  const f = await fixture({ props: { mediaKeys: {}, srcObject: source, currentSrc: "" }, display: {}, globals: { MediaSource, MediaStream } });
  assert.equal(f.ui.visible(), true);
  f.open();
  assert.equal(f.state(), "ready");
  assert.match(f.note(), /Protected playback.*tab/i);
  f.primary();
  await settle();
  assert.equal(f.state(), "recording");
  assert.equal(f.displayCalls.length, 1);
  assert.equal(f.player.style.getPropertyValue("filter"), "blur(0px)");
  f.dismiss();
  await settle();
  assert.equal(f.state(), null);
  assert.ok(f.displayTracks.every(t => t.readyState === "ended"));
  const call = await fixture({ props: { srcObject: new MediaStream() }, globals: { MediaSource, MediaStream } });
  call.open();
  assert.equal(call.state(), null);
  assert.deepEqual(call.streams, []);
});

test("protected player recording handles browser limits, canceled shares, wrong surfaces and missing audio", async () => {
  const unsupported = await fixture({ props: { mediaKeys: {} } });
  unsupported.open();
  unsupported.primary();
  await settle();
  assert.equal(unsupported.state(), "ready");
  assert.match(unsupported.note(), /Use Record a tab/);
  assert.equal(unsupported.encoders.length, 0);

  for (const fail of ["NotAllowedError", "AbortError", "NotReadableError"]) {
    const f = await fixture({ props: { mediaKeys: {} }, display: { fail } });
    f.open();
    f.primary();
    await settle();
    assert.equal(f.state(), "ready");
    assert.match(f.note(), fail === "NotReadableError" ? /cannot capture this tab/ : /No tab was shared/);
    assert.equal(f.encoders.length, 0);
  }

  const win = await fixture({ props: { mediaKeys: {} }, display: { surface: "window" } });
  win.open();
  win.primary();
  await settle();
  assert.equal(win.state(), "ready");
  assert.match(win.note(), /Choose this tab/);
  assert.ok(win.displayTracks.every(t => t.readyState === "ended"));

  const crop = await fixture({ props: { mediaKeys: {} }, display: { cropFail: true } });
  crop.open();
  crop.primary();
  await settle();
  assert.equal(crop.state(), "ready");
  assert.match(crop.note(), /Share this tab/);
  assert.equal(crop.player.style.getPropertyValue("filter"), "");
  assert.ok(crop.displayTracks.every(t => t.readyState === "ended"));

  const quiet = await fixture({ props: { mediaKeys: {} }, display: { audio: false } });
  quiet.open();
  quiet.primary();
  await settle();
  assert.equal(quiet.state(), "ready");
  assert.match(quiet.note(), /No tab audio/);
  assert.equal(quiet.encoders.length, 0);
  assert.equal(quiet.player.style.getPropertyValue("filter"), "");
  assert.ok(quiet.displayTracks.every(t => t.readyState === "ended"));
  quiet.sound().checked = false;
  quiet.primary();
  await settle();
  assert.equal(quiet.state(), "recording");
  assert.doesNotMatch(quiet.encoders[0].options.mimeType, /opus/);
  assert.equal(quiet.encoders[0].stream.getAudioTracks().length, 0);
  quiet.dismiss();
  await settle();
  assert.equal(quiet.state(), null);
  assert.equal(quiet.player.style.getPropertyValue("filter"), "");
});

test("protected player disk mode opens the file after sharing and cleans up when canceled", async () => {
  let calls = 0;
  const f = await fixture({
    props: { mediaKeys: {} }, display: {},
    picker: async () => { calls++; throw Object.assign(Error("cancel"), { name: "AbortError" }); },
  });
  f.open();
  f.disk().checked = true;
  f.primary();
  await settle();
  assert.equal(calls, 1);
  assert.equal(f.state(), "ready");
  assert.match(f.note(), /No file was chosen/);
  assert.equal(f.displayCalls.length, 1);
  assert.equal(f.player.style.getPropertyValue("filter"), "");
  assert.ok(f.displayTracks.every(t => t.readyState === "ended"));
  f.dismiss();
});

test("switching source, ending tracks and closing the page release only the captured tracks", async () => {
  for (const reason of ["source", "track", "encrypted", "exit", "ended"]) {
    const f = await fixture();
    f.open();
    f.primary();
    const [stream] = f.streams;
    if (reason === "source") { f.player.currentSrc += "next"; f.advance(500); }
    if (reason === "track") {
      const gone = stream.tracks.pop();
      gone.stop();
      stream.fire("removetrack");
    }
    if (reason === "encrypted") f.player.fire("encrypted");
    if (reason === "exit") f.ui.window.fire("pagehide");
    if (reason === "ended") f.player.fire("ended");
    await settle();
    assert.equal(f.player.paused, false);
    assert.ok(stream.tracks.every(t => t.readyState === "ended"));
    assert.equal(f.downloads.length, ["encrypted", "exit"].includes(reason) ? 0 : 1, reason);
    for (const url of f.downloads) URL.revokeObjectURL(url);
  }
});

test("player disk mode closes after the last frame, abandoning the picker aborts without capturing", async () => {
  for (const abandon of [false, true]) {
    let grant, closed = 0, aborted = 0;
    const written = [];
    const f = await fixture({ picker: () => new Promise(resolve => { grant = resolve; }) });
    f.open();
    f.disk().checked = true;
    f.primary();
    if (abandon) f.dismiss();
    grant({ async createWritable() {
      return { async write(chunk) { written.push(await chunk.text()); }, async close() { closed++; }, async abort() { aborted++; } };
    } });
    await settle();
    if (abandon) {
      assert.equal(f.streams.length, 0);
      assert.equal(aborted, 1);
      assert.equal(closed, 0);
      continue;
    }
    f.encoders[0].ondataavailable({ data: new Blob(["head"]) });
    f.primary();
    await settle();
    assert.deepEqual(written, ["head", "tail"]);
    assert.equal(aborted, 0);
    assert.equal(closed, 1);
    assert.equal(f.state(), "saved");
    assert.deepEqual(f.downloads, []);
  }
});

const canvas = { tagName: "CANVAS", localName: "canvas", currentSrc: undefined, readyState: undefined, width: 640, height: 360 };

test("canvas selection is explicit, video only, and never inherits a page download", async () => {
  for (const viaPopup of [true, false]) {
    const f = await fixture({ props: canvas });
    assert.equal(f.ui.visible(), false);
    if (viaPopup) {
      let ready;
      f.ui.receive({ type: "klippo-select-canvas" }, {}, reply => { ready = reply.ok; });
      assert.equal(ready, true);
    }
    f.ui.hover(100, f.player, { isTrusted: false, shiftKey: true });
    assert.equal(f.ui.visible(), false);
    f.ui.hover(100, f.player, { isTrusted: true, shiftKey: !viaPopup });
    assert.equal(f.ui.visible(), true);
    assert.equal(f.ui.main.title, "Record this canvas");
    assert.deepEqual(f.ui.reports(), []);
    f.open(false);
    assert.equal(f.state(), null);
    f.open();
    assert.match(f.note(), /video only.*Record a tab/);
    f.primary(false);
    assert.equal(f.streams.length, 0);
    f.primary();
    assert.equal(f.player.captureRate, 30);
    assert.equal(f.state(), "recording");
    assert.equal(f.streams[0].getAudioTracks().length, 0);
    assert.doesNotMatch(f.encoders[0].options.mimeType, /opus/);
    f.pause();
    assert.equal(f.state(), "paused");
    f.pause();
    assert.equal(f.state(), "recording");
    f.player.isConnected = false;
    f.advance(500);
    await settle();
    assert.equal(f.state(), "retry");
    assert.equal(f.downloads.length, 1);
    assert.deepEqual(f.ui.downloads(), []);
    URL.revokeObjectURL(f.downloads[0]);
    f.dismiss();
  }
});

test("canvas respects exclusions, device streams, browser denials and Escape, and stays usable with protected playback", async () => {
  for (const opts of [{ config: { exceptions: ["example.org"] } }, { config: { types: ["mp4"] } },
    { peers: [Object.assign(new Video({}), { srcObject: {} })] }]) {
    const f = await fixture({ props: canvas, ...opts });
    let allowed;
    f.ui.receive({ type: "klippo-select-canvas" }, {}, reply => { allowed = reply.ok; });
    assert.equal(allowed, false);
    f.ui.hover(100, f.player, { isTrusted: true, shiftKey: true });
    assert.notEqual(f.ui.main.title, "Record this canvas");
    assert.equal(f.streams.length, 0);
  }
  for (const opts of [{ items: [{ ...item(master), encrypted: true }] }, { peers: [Object.assign(new Video({}), { mediaKeys: {} })] }]) {
    const f = await fixture({ props: canvas, ...opts });
    let allowed;
    f.ui.receive({ type: "klippo-select-canvas" }, {}, reply => { allowed = reply.ok; });
    assert.equal(allowed, true, "protected playback does not block a canvas");
    f.ui.hover(100, f.player, { isTrusted: true, shiftKey: true });
    assert.equal(f.ui.main.title, "Record this canvas");
    assert.equal(f.streams.length, 0);
  }
  const f = await fixture({ props: canvas, denied: true });
  f.ui.receive({ type: "klippo-select-canvas" }, {}, () => {});
  f.ui.hover(100, f.player, { isTrusted: true });
  f.ui.document.fire("keydown", f.ui.document, { key: "Escape" });
  f.ui.hover(100, f.player, { isTrusted: true });
  assert.equal(f.ui.visible(), false);
  f.ui.hover(100, f.player, { isTrusted: true, shiftKey: true });
  f.open();
  f.primary();
  assert.match(f.note(), /canvas does not allow/);
  assert.equal(f.state(), "ready");
  assert.equal(f.encoders.length, 0);
  f.dismiss();
});

test("worker MediaSourceHandle recordings keep only their original player, including audio", async () => {
  class MediaStream {}
  class MediaSourceHandle {}
  const globals = { MediaSourceHandle, MediaStream };
  for (const items of [[], [item(master)], [{ ...item(master), kind: "file" }]]) {
    const f = await fixture({ items, props: { currentSrc: "", srcObject: new MediaSourceHandle() }, globals });
    assert.equal(f.ui.visible(), true);
    f.open();
    assert.equal(f.state(), "ready");
    f.primary();
    assert.equal(f.state(), "recording");
    assert.match(f.encoders[0].options.mimeType, /opus/);
    f.player.srcObject = new MediaSourceHandle();
    f.advance(500);
    await settle();
    assert.equal(f.state(), "retry");
    assert.equal(f.downloads.length, 1);
    assert.ok(f.streams[0].tracks.every(t => t.readyState === "ended"));
    assert.deepEqual(f.ui.downloads(), []);
    URL.revokeObjectURL(f.downloads[0]);
    f.dismiss();
  }
  for (const srcObject of [new MediaStream(), { [Symbol.toStringTag]: "MediaSourceHandle" }]) {
    const f = await fixture({ props: { currentSrc: "", srcObject }, globals });
    f.open();
    assert.equal(f.state(), null);
  }
});
