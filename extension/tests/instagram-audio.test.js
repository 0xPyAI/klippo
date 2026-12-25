"use strict";
const test = require("node:test");
const assert = require("node:assert/strict");
const { loadBackground, sleep } = require("./harness");
const m = require("./media");

const page = "https://www.instagram.com/reel/example/";
const asset = "9007199254740992";
const other = "9007199254740993"; // These two IDs round to the same JS Number.
function track(audio, { id = asset, host, folder, name, tag, extra = {} } = {}) {
  const info = {
    vencode_tag: "ig-xpvds.clips.c2-C3." + (tag ?? (audio ? "dash_ln_heaac_vbr3_audio" : "dash_vp9_720p")),
    client_name: "ig", video_id: null, xpv_asset_id: id, duration_s: 12, ...extra,
  };
  const json = JSON.stringify(info).replace(/"xpv_asset_id":"(\d+)"/, '"xpv_asset_id":$1');
  const efg = Buffer.from(json).toString("base64url");
  return "https://" + (host || (audio ? "b.cdninstagram.com" : "a.cdninstagram.com")) +
    "/o1/v/t2/f2/" + (folder || (audio ? "m78" : "m367")) + "/" + (name || (audio ? "a" : "v")) +
    ".mp4?efg=" + efg + "&oh=fake%2Bpart~one%3D&oe=abcdef";
}

const video = track(false);
const sound = track(true);
function mp4(tracks, kb = 420, seconds = 12) {
  const entries = [];
  if (tracks.includes("v")) entries.push(m.videoTrack({ seconds }));
  if (tracks.includes("a")) entries.push(m.audioTrack({ seconds }));
  if (tracks.includes("e")) entries.push(m.box("pssh", Buffer.alloc(32)));
  return Buffer.concat([m.ftyp(), m.box("moov", m.mvhd(1000, seconds * 1000), ...entries), m.box("mdat", Buffer.alloc(kb * 1024))]);
}

function session(files, { waitFor, config, incognito = false } = {}) {
  const net = m.server(files);
  const sent = [];
  const bg = loadBackground({
    fetch: async (url, init) => {
      if (waitFor) await waitFor(url);
      return net.fetch(url, init);
    },
    api: {
      "tabs.get": async id => ({ id, url: page, title: "Example Reel", incognito }),
      "runtime.sendNativeMessage": async (_host, message) => {
        if (message.action === "download") sent.push(message);
        return { status: "ok", ...config };
      },
    },
  });
  function capture(url, { id = 1, mime = "video/mp4", from = 0, documentUrl = page } = {}) {
    const end = from + 1023;
    bg.listeners["webRequest.onHeadersReceived"][0]({
      tabId: id, frameId: 0, type: "xmlhttprequest", method: "GET", statusCode: 206, documentUrl,
      url: url + "&bytestart=" + from + "&byteend=" + end,
      responseHeaders: [
        { name: "Content-Type", value: mime }, { name: "Content-Length", value: "1024" },
        { name: "Content-Range", value: "bytes " + from + "-" + end + "/" + files[url].length },
      ],
    });
  }
  async function settle() {
    await new Promise(resolve => setImmediate(resolve));
    for (let i = 0; i < 150; i++) {
      if (bg.get("!detailsQueue.length && !detailsRunning")) return;
      await sleep(10);
    }
    assert.fail("file inspection did not finish");
  }
  const rows = () => bg.context.visibleItems(1);
  const row = url => rows().find(i => i.url === url);
  const download = key => bg.context.handleMessage({ type: "download-media", tabId: 1, key }, {});
  return { bg, capture, settle, row, rows, download, sent, requests: net.requests };
}

test("Instagram pairs short MP4 sound from another CDN with its Reel in the panel, popup and native request", async () => {
  const files = { [video]: mp4("v", 900), [sound]: mp4("a", 84) };
  const { bg, capture, settle, rows, download, sent, requests } = session(files);
  capture(video);
  capture(sound);
  capture(sound, { from: 1024 });
  await settle();
  const combined = files[video].length + files[sound].length;
  assert.equal(rows().length, 2);
  const [picture, audio] = rows();
  assert.equal(picture.url, video);
  assert.match(picture.text, /to download.*with audio$/);
  assert.equal(picture.size, combined);
  assert.match(audio.text, /^Audio only/);
  const popup = await bg.context.handleMessage({ type: "get-media", tabId: 1 }, {});
  assert.equal(popup.items[0].text, picture.text);
  assert.equal((await download(video)).ok, true);
  assert.equal(sent[0].url, video);
  assert.equal(sent[0].audio_url, sound);
  assert.equal(sent[0].media.expects_audio, true);
  assert.equal(sent[0].media.estimate, combined);
  assert.equal(sent[0].file_size, null);
  assert.equal(requests.length, 2, "no repeated file probes for later ranges");
  await download(sound);
  assert.equal(sent[1].media.audio_only, true);
  assert.equal(sent[1].audio_url, "");
});

test("Instagram rejects another Reel in the same folder even with identical duration, and ignores other tabs", async () => {
  const wrong = track(true, { id: other, host: "a.cdninstagram.com", folder: "m367" });
  const { capture, settle, row, download, sent } = session({ [video]: mp4("v"), [sound]: mp4("a", 24), [wrong]: mp4("a", 600) });
  capture(wrong);
  capture(video);
  capture(sound, { id: 2 });
  await settle();
  assert.match(row(video).text, /video only/i);
  assert.doesNotMatch(row(video).text, /with audio|no sound in this video/);
  assert.match(row(video).note, /sound/i);
  capture(sound);
  await settle();
  assert.match(row(video).text, /with audio$/);
  await download(video);
  assert.equal(sent[0].audio_url, sound);
});

test("Instagram recognizes a short audio-first response from FB CDN and a video reported by the page", async () => {
  const a = track(true, { host: "instagram.fxyz-1.fna.fbcdn.net", id: null, extra: { video_id: "123456" } });
  const v = track(false, { id: null, extra: { video_id: "123456" } });
  const { bg, capture, settle, row, download, sent, requests } = session({ [a]: mp4("a", 15), [v]: mp4("v", 171) }, { incognito: true });
  capture(a, { mime: "application/octet-stream" });
  await bg.context.handleMessage({ type: "element-media", url: v, pageUrl: page }, { tab: { id: 1 } });
  await settle();
  assert.match(row(v).text, /with audio$/);
  await download(v);
  assert.equal(sent[0].audio_url, a);
  assert.equal(sent[0].private, true);
  assert.ok(requests.every(r => r.init.credentials === "omit"));
});

test("Instagram leaves embedded sound intact and skips encrypted, mismatched and untrusted audio", async () => {
  const bad = track(true, { host: "cdninstagram.com.invalid" });
  const enc = track(true, { name: "protected" });
  const long = track(true, { name: "different" });
  const full = track(false, { name: "both", tag: "progressive" });
  const { capture, settle, row, download, sent } = session({
    [video]: mp4("v"), [bad]: mp4("a"), [enc]: mp4("ae"), [long]: mp4("a", 420, 52), [full]: mp4("va"), [sound]: mp4("a", 82),
  });
  for (const url of [video, bad, enc, long]) capture(url);
  await settle();
  assert.doesNotMatch(row(video).text, /with audio/);
  assert.equal(row(enc).disabled, true);
  capture(sound);
  capture(full);
  await settle();
  assert.match(row(video).text, /with audio/);
  await download(full);
  assert.equal(sent[0].audio_url, "");
  assert.equal(sent[0].media.expects_audio, true);
  assert.equal(sent[0].file_size, row(full).size);
});

test("an early Instagram download waits for a small, unlabelled MP4 to be identified as audio", async () => {
  const a = track(true, { tag: "dash_stream" });
  let release;
  const gate = new Promise(resolve => { release = resolve; });
  const { capture, download, sent } = session({ [a]: mp4("a", 80), [video]: mp4("v") }, { waitFor: url => url === a && gate });
  capture(video);
  capture(a);
  const result = download(video);
  await sleep(30);
  release();
  assert.equal((await result).ok, true);
  assert.equal(sent[0].audio_url, a);
});

test("one-click requests cannot silently downgrade if the sound has disappeared", async () => {
  const { bg, capture, settle, row, download, sent } = session({ [video]: mp4("v"), [sound]: mp4("a", 120) });
  capture(video);
  capture(sound);
  await settle();
  assert.match(row(video).text, /with audio/);
  bg.get("media").get(1).splice(1, 1);
  const response = await download(video);
  assert.equal(response.ok, false);
  assert.match(response.error, /sound/);
  assert.equal(sent.length, 0);
  const selected = row(video);
  assert.equal(selected.videoOnly, true);
  await bg.context.handleMessage({ type: "download-media", key: selected.key, videoOnly: true, tabId: 1 }, {});
  assert.equal(sent[0].audio_url, "");
  assert.equal(sent[0].media.expects_audio, false);
});

test("Instagram uses track metadata when header reads fail, and preserves the audio preset", async () => {
  const { bg, capture, settle, rows, sent } = session({ [video]: mp4("v"), [sound]: mp4("a", 36) }, {
    waitFor: async () => { throw Error("metadata unavailable"); }, config: { video_quality: "Audio" },
  });
  capture(video);
  capture(sound);
  await settle();
  assert.match(rows()[0].text, /^Audio only/);
  assert.match(rows()[1].text, /with audio$/);
  await bg.listeners["contextMenus.onClicked"][0]({
    menuItemId: "klippo-download", mediaType: "video", srcUrl: video + "&bytestart=0&byteend=1023", pageUrl: page,
  }, { id: 1 });
  assert.equal(sent[0].url, video);
  assert.equal(sent[0].audio_url, sound);
});

test("equal times and a shared folder are insufficient when Instagram IDs are missing or conflict", async () => {
  const inFolder = { host: "a.cdninstagram.com", folder: "m367", id: null };
  const a = track(true, inFolder);
  const v = track(false, inFolder);
  const x = track(false, { extra: { video_id: 12 } });
  const y = track(true, { ...inFolder, id: asset, extra: { video_id: 13 } });
  const { capture, settle, row } = session({ [v]: mp4("v"), [a]: mp4("a"), [x]: mp4("v"), [y]: mp4("a") });
  for (const url of [a, v, x, y]) capture(url);
  await settle();
  assert.equal(row(v).videoOnly, true);
  assert.equal(row(x).videoOnly, true);
});

test("closing the tab during a pending Instagram inspection cancels the handoff", async () => {
  let release;
  const gate = new Promise(resolve => { release = resolve; });
  const { bg, capture, download, sent } = session({ [video]: mp4("v"), [sound]: mp4("a", 37) }, { waitFor: () => gate });
  capture(video);
  capture(sound);
  const pending = download(video);
  await new Promise(resolve => setImmediate(resolve));
  bg.listeners["tabs.onRemoved"][0](1);
  release();
  assert.equal((await pending).ok, false);
  assert.equal(sent.length, 0);
  assert.equal(bg.get("media").has(1), false);
});
