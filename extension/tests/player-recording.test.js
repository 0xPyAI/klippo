"use strict";
const test = require("node:test");
const assert = require("node:assert/strict");
const { Element, Video, panel, item, master } = require("./panel");
const settle = () => new Promise(resolve => setImmediate(resolve));

function click(button, trusted = true) {
  button.fire("click", button, { isTrusted: trusted });
}

async function fixture({ audio = true, items = [item(master)], config, props, denied, picker } = {}) {
  const player = Object.assign(new Video({}), { paused: false }, props);
  const encoders = [], downloads = [], streams = [];
  let host, tick, now = 0;
  function track(kind) {
    return Object.assign(new Element("track"), { kind, readyState: "live", muted: false, stop() { this.readyState = "ended"; } });
  }
  player.captureStream = () => {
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
  const ui = await panel({ globals: { Blob, MediaRecorder, setInterval(fn) { tick = fn; return 1; }, clearInterval() { tick = null; } },
    videos: [player], items, config, now: () => now });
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
    player, ui, encoders, streams, downloads,
    state: () => host?.isConnected ? box().getAttribute("data-state") : null,
    note: () => box().children[1].textContent,
    sound: () => box().children[2].children[0].children[0],
    disk: () => box().children[2].children[1].children[0],
    open: trusted => click(items.length ? ui.record : ui.main, trusted),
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

test("device streams, protection and excluded sites block recording, cross-origin denial doesn't share the tab", async () => {
  for (const opts of [{ props: { mediaKeys: {} } }, { props: { srcObject: {} } }, { config: { exceptions: ["lessons.example.org"] } },
    { items: [{ ...item(master), encrypted: true, disabled: true }] }]) {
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
