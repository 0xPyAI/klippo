"use strict";
const test = require("node:test");
const assert = require("node:assert/strict");
const path = require("node:path");
const fs = require("node:fs");
const vm = require("node:vm");
const { loadBackground } = require("./harness");
const { server } = require("./media");

const videoId = "abcdefghijk";
const tab = { id: 8, url: "https://www.youtube.com/watch?v=" + videoId };
const mediaHost = "https://cdn.example.org/";
const master = mediaHost + "live.m3u8";
const variant = mediaHost + "720.m3u8";
const live = "#EXTM3U\n#EXT-X-TARGETDURATION:6\n#EXT-X-MEDIA-SEQUENCE:42\n#EXTINF:6,\n42.ts\n";

function player({ description, markers, otherVideo, isLive, isLiveNow, hls, drm, list, playlist } = {}) {
  const location = new URL(tab.url);
  if (list) location.searchParams.set("list", list);
  const events = {};
  let posted;
  const window = {
    postMessage: message => { posted = message; },
    addEventListener: (type, fn) => { events[type] = fn; },
    ytInitialPlayerResponse: {
      microformat: { playerMicroformatRenderer: { liveBroadcastDetails: { isLiveNow } } },
      videoDetails: { videoId, lengthSeconds: "4000", shortDescription: description, isLive },
      streamingData: { adaptiveFormats: [], hlsManifestUrl: hls, drmParams: drm },
    },
    ytInitialData: {
      currentVideoEndpoint: { watchEndpoint: { videoId: otherVideo || videoId } },
      contents: { twoColumnWatchNextResults: { playlist: { playlist } } },
      playerOverlays: { playerOverlayRenderer: { decoratedPlayerBarRenderer: { decoratedPlayerBarRenderer: {
        playerBar: { multiMarkersPlayerBarRenderer: { markersMap: markers } },
      } } } },
    },
  };
  const document = { getElementById: () => null, addEventListener() {} };
  const folder = process.env.KLIPPO_BACKGROUND ? path.dirname(process.env.KLIPPO_BACKGROUND) : path.join(__dirname, "..", "chromium");
  vm.runInNewContext(fs.readFileSync(path.join(folder, "youtube_main.js"), "utf8"), {
    URL, location, document, window, setInterval() {},
  });
  events.message({ source: window, data: { klippo: "youtube-request" } });
  return JSON.parse(JSON.stringify(posted.info));
}

function session(files) {
  const net = server(files);
  let message;
  const bg = loadBackground({
    fetch: net.fetch,
    api: {
      "tabs.get": async () => tab,
      "runtime.sendNativeMessage": async (_, msg) => {
        if (msg.action === "download") message = msg;
        return { status: "ok" };
      },
    },
  });
  const send = async key => {
    assert.equal((await bg.context.downloadMedia(tab.id, key)).ok, true);
    return message;
  };
  return { bg, send, net, items: () => bg.context.visibleItems(tab.id) };
}

test("YouTube chapter markers preserve millisecond boundaries and ignore other videos", () => {
  const marker = (timeRangeStartMillis, text) => ({ chapterRenderer: { timeRangeStartMillis, title: { runs: [{ text }] } } });
  const markers = [{ key: "DESCRIPTION_CHAPTERS", value: { chapters: [
    marker(0, "Intro"), marker(15300, "Main"), marker(15300, "Duplicate"), marker(4000000, "Too late"),
  ] } }];
  assert.deepEqual(player({ markers }).chapters, [
    { title: "Intro", start_ms: 0, end_ms: 15300 }, { title: "Main", start_ms: 15300, end_ms: 4000000 },
  ]);
  assert.deepEqual(player({ markers, otherVideo: "zyxwvutsrqp" }).chapters, []);
  assert.deepEqual(player({ markers, drm: "protected" }).chapters, []);
  assert.deepEqual(player({ markers, isLive: true }).chapters, []);
});

test("playlist titles reach the desktop only for the active playlist and video", async () => {
  const list = "PLexample";
  const playlist = { playlistId: list, title: { runs: [{ text: "Travel" }, { text: " lessons" }] } };
  const info = player({ list, playlist });
  assert.equal(info.playlist, "Travel lessons");
  assert.equal(player({ playlist }).playlist, "");
  assert.equal(player({ list: "another", playlist }).playlist, "");
  assert.equal(player({ list, playlist, otherVideo: "other" }).playlist, "");
  const { bg, send, items } = session({});
  info.formats = [
    { itag: 140, mime: 'audio/mp4; codecs="mp4a.40.2"', audioDefault: true, size: 1000 },
    { itag: 137, mime: 'video/mp4; codecs="avc1.640028"', height: 1080, size: 7500 },
  ];
  await bg.context.handleMessage({ type: "youtube-info", info }, { tab: { ...tab, url: tab.url + "&list=" + list } });
  bg.get("youtube").get(tab.id).templates = [{ url: mediaHost + "stream", body: "AA==" }];
  assert.equal(items().length, 2);
  for (const item of items()) {
    const sent = await send(item.key);
    assert.equal(sent.media.playlist, "Travel lessons");
    assert.equal(sent.url, tab.url);
  }
});

test("timestamped descriptions reach the native chapter picker for video and audio", async () => {
  const { bg, send, items } = session({});
  const info = player({ description: "Welcome\n00:00 Intro\n02:30 - Test\n1:02:03 Finale" });
  assert.deepEqual(info.chapters.map(c => c.start_ms), [0, 150000, 3723000]);
  assert.equal(info.chapters[1].title, "Test");
  info.formats = [
    { itag: 140, mime: 'audio/mp4; codecs="mp4a.40.2"', audioDefault: true, size: 1000 },
    { itag: 137, mime: 'video/mp4; codecs="avc1.640028"', height: 1080, size: 7500 },
  ];
  info.chapters.push({ title: "bad", start_ms: -2, end_ms: 500 });
  await bg.context.handleMessage({ type: "youtube-info", info }, { tab });
  bg.get("youtube").get(tab.id).templates = [{ url: mediaHost + "stream", body: "AA==" }];
  assert.equal(items().length, 2);
  for (const item of items()) {
    assert.match(item.text, /3 chapters/);
    const sent = await send(item.key);
    assert.equal(sent.media.duration, 4000);
    assert.equal(sent.media.chapters.length, 3);
    assert.equal(sent.media.chapters[2].end_ms, 4000000);
  }
});

test("live HLS in the panel has a recording action and no invented transfer size", async () => {
  const { bg, send, items } = session({
    [master]: '#EXTM3U\n#EXT-X-STREAM-INF:RESOLUTION=1280x720,BANDWIDTH=1200000,AVERAGE-BANDWIDTH=900000\n720.m3u8',
    [variant]: live,
  });
  bg.get("media").set(tab.id, [{ kind: "hls", key: master, url: master }]);
  await bg.context.inspectPlaylist(tab.id, master);
  await bg.context.inspectPlaylist(tab.id, variant);
  const [item] = items();
  assert.match(item.text, /LIVE · Record.*720p/);
  assert.equal(item.size, null);
  assert.equal(item.disabled, false);
  const sent = await send(item.key);
  assert.equal(sent.media.live, true);
  assert.equal(sent.media.duration, 0);
  assert.equal(sent.media.estimate, null);
  assert.equal(sent.master_url, master);
  assert.equal(sent.url, variant);
});

test("YouTube live uses the HLS playlist without an on-demand session and rejects untrusted hosts", async () => {
  const hls = "https://manifest.googlevideo.com/api/manifest/hls_variant/sample/index.m3u8";
  assert.equal(player({ isLiveNow: true, hls }).liveManifest, hls);
  assert.equal(player({ isLiveNow: false, hls }).liveManifest, "");
  const { bg, items, send } = session({ [hls]: live });
  await bg.context.handleMessage({ type: "youtube-info", info: player({ isLive: true, hls }) }, { tab });
  assert.equal(items().length, 1);
  const sent = await send(items()[0].key);
  assert.equal(sent.media_type, "hls");
  assert.equal(sent.media.live, true);
  assert.equal(sent.url, hls);
  for (const info of [player({ isLive: true, hls: master }), player({ isLive: true, hls, drm: "protected" })]) {
    const other = session({});
    await other.bg.context.handleMessage({ type: "youtube-info", info }, { tab });
    assert.equal(other.net.requests.length, 0);
    assert.equal(other.items()[0].disabled, true);
  }
});

test("protected live media cannot be sent to the native host", async () => {
  const { bg, items } = session({ [master]: live.replace("#EXTINF:", '#EXT-X-KEY:METHOD=SAMPLE-AES,URI="key"\n#EXTINF:') });
  bg.get("media").set(tab.id, [{ kind: "hls", key: master, url: master }]);
  await bg.context.inspectPlaylist(tab.id, master);
  assert.equal(items()[0].disabled, true);
  assert.equal((await bg.context.downloadMedia(tab.id, master)).ok, false);
});

test("quality choices inherit a live rendition even if it loads before the master", async () => {
  const low = mediaHost + "360.m3u8";
  const index = "#EXTM3U\n#EXT-X-STREAM-INF:RESOLUTION=1280x720,BANDWIDTH=1200000\n720.m3u8\n" +
    "#EXT-X-STREAM-INF:RESOLUTION=640x360,BANDWIDTH=400000\n360.m3u8";
  for (const order of [[master, variant], [variant, master]]) {
    const { bg, send, items } = session({ [master]: index, [variant]: live });
    bg.get("media").set(tab.id, [master, variant].map(key => ({ kind: "hls", key, url: key })));
    for (const key of order) await bg.context.inspectPlaylist(tab.id, key);
    assert.equal(items().length, 2);
    for (const item of items()) {
      assert.match(item.text, /LIVE · Record/);
      assert.equal(item.size, null);
    }
    const sent = await send(low);
    assert.equal(sent.media.live, true);
    assert.equal(sent.master_url, master);
  }
});

test("an ended playlist and a declared VOD never start a recording", async () => {
  for (const end of ["#EXT-X-ENDLIST", "#EXT-X-PLAYLIST-TYPE:VOD"]) {
    const { bg, send, items } = session({ [variant]: live + end });
    bg.get("media").set(tab.id, [{ kind: "hls", key: variant, url: variant, averageBandwidth: 400000 }]);
    await bg.context.inspectPlaylist(tab.id, variant);
    assert.doesNotMatch(items()[0].text, /LIVE/);
    assert.equal(items()[0].size, 300000);
    const sent = await send(variant);
    assert.equal(sent.media.live, false);
    assert.equal(sent.media.duration, 6);
  }
});

test("a protected HLS master keeps unencrypted-looking child playlists disabled", async () => {
  const index = '#EXTM3U\n#EXT-X-SESSION-KEY:METHOD=SAMPLE-AES,URI="skd://test"\n' +
    "#EXT-X-STREAM-INF:RESOLUTION=1280x720,BANDWIDTH=1200000\n720.m3u8";
  const { bg, items } = session({ [master]: index, [variant]: live });
  bg.get("media").set(tab.id, [{ kind: "hls", key: master, url: master }]);
  await bg.context.inspectPlaylist(tab.id, master);
  await bg.context.inspectPlaylist(tab.id, variant);
  assert.equal(items().length, 1);
  assert.equal(items()[0].disabled, true);
  assert.equal((await bg.context.downloadMedia(tab.id, variant)).ok, false);
});
