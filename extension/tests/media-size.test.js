"use strict";
const test = require("node:test");
const assert = require("node:assert/strict");
const { loadBackground } = require("./harness");
const { server } = require("./media");

const root = "https://cdn.example.org/";
const master = root + "index.m3u8";
const video = root + "video.m3u8";
const audio = root + "audio.m3u8";

function session(files = {}) {
  const net = server(files);
  let sent;
  const bg = loadBackground({
    fetch: net.fetch,
    api: {
      "runtime.sendNativeMessage": async (_host, msg) => {
        sent = msg;
        return { status: "ok" };
      },
    },
  });
  const media = [];
  bg.get("media").set(1, media);
  async function playlist(url) {
    if (!media.some(m => m.key === url)) media.push({ key: url, url, kind: "hls" });
    await bg.context.inspectPlaylist(1, url);
  }
  async function download(url) {
    assert.equal((await bg.context.downloadMedia(1, url)).ok, true);
    return sent;
  }
  const row = (url) => bg.context.visibleItems(1).find(m => m.url === url);
  return { bg, media, row, playlist, download, requests: net.requests };
}

test("HLS uses the average for each quality and keeps fractional seconds through native handoff", async () => {
  const { row, playlist, download, requests } = session({
    [master]: '#EXTM3U\n#EXT-X-STREAM-INF:PROGRAM-ID=1,AVERAGE-BANDWIDTH=2097152,BANDWIDTH=3145728,RESOLUTION=1280x720\nvideo.m3u8\n' +
      '#EXT-X-STREAM-INF:BANDWIDTH=1572864, AVERAGE-BANDWIDTH=1048576,RESOLUTION=854x480\nlow.m3u8\n',
    [video]: "#EXTM3U\n#EXTINF:6,\na.ts\n#EXTINF:4.25,\nb.ts\n#EXT-X-ENDLIST\n",
  });
  await playlist(master);
  await playlist(video);
  assert.match(row(video).text, /~2\.56 MB/);
  assert.equal(row(video).size, 2686976);
  assert.equal(row(root + "low.m3u8").size, 1343488);
  const sent = await download(video);
  assert.equal(sent.media.estimate, row(video).size);
  assert.equal(sent.file_size, null);
  assert.deepEqual(requests.map(r => r.url), [master, video], "no extra playlist or segment downloads");
});

test("HLS sums complete byte ranges, initialization and separate audio, without counting audio twice", async () => {
  const { row, playlist, download } = session({
    [master]: '#EXTM3U\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="a",URI="audio.m3u8"\n' +
      '#EXT-X-STREAM-INF:BANDWIDTH=3145728,AVERAGE-BANDWIDTH=2097152,AUDIO="a"\nvideo.m3u8\n',
    [video]: '#EXTM3U\n#EXT-X-MAP:URI="v.mp4",BYTERANGE="1024@0"\n#EXTINF:4,\n#EXT-X-BYTERANGE:500000@1024\nv.mp4\n#EXTINF:4,\n#EXT-X-BYTERANGE:600000\nv.mp4\n#EXT-X-ENDLIST\n',
    [audio]: '#EXTM3U\n#EXTINF:8,\n#EXT-X-BYTERANGE:120000@0\na.mp4\n#EXT-X-ENDLIST\n',
  });
  await playlist(master);
  await playlist(video);
  assert.equal(row(video).size, 2097152, "the master average already includes audio");
  await playlist(audio);
  assert.equal(row(video).size, 1221024);
  assert.match(row(video).text, /~1\.16 MB.*with audio/);
  const sent = await download(video);
  assert.equal(sent.audio_url, audio);
  assert.equal(sent.media.estimate, 1221024);
  assert.equal(sent.file_size, null);
});

test("incomplete HLS ranges and peak bandwidth alone do not give a file size", async () => {
  const { row, playlist, download } = session({
    [master]: '#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=3145728\nvideo.m3u8\n',
    [video]: "#EXTM3U\n#EXTINF:5,\n#EXT-X-BYTERANGE:400000@0\nv.mp4\n#EXTINF:5,\nend.mp4\n#EXT-X-ENDLIST\n",
  });
  await playlist(master);
  await playlist(video);
  assert.equal(row(video).size, null);
  assert.doesNotMatch(row(video).text, /[KMG]B/);
  assert.equal((await download(video)).media.estimate, null);
});

test("a separate audio file contributes to the merged estimate only when both sizes are known", async () => {
  const { media, row, download } = session();
  const url = root + "clip.mp4";
  const sound = root + "sound.m4a";
  media.push({ key: url, url, kind: "file", mime: "video/mp4", hasAudio: false, size: 10485760 });
  media.push({ key: sound, url: sound, kind: "file", mime: "audio/mp4" });
  assert.equal(row(url).size, null);
  assert.doesNotMatch(row(url).text, /10\.0/);
  media[1].size = 524288;
  assert.equal(row(url).size, 11010048);
  assert.match(row(url).text, /~10\.50 MB.*with audio/);
  const sent = await download(url);
  assert.equal(sent.audio_url, sound);
  assert.equal(sent.media.estimate, row(url).size);
  assert.equal(sent.file_size, null);
  media[0].hasAudio = true;
  assert.equal(row(url).size, 10485760);
  assert.match(row(url).text, /· 10\.00 MB$/);
});

test("a verified whole-file size survives weaker part responses and stale URL hints", async () => {
  const url = root + "clip.mp4?clen=9999999";
  const { bg, row, download, media } = session({ [url]: Buffer.alloc(1048576) });
  const details = { tabId: 1, type: "media", statusCode: 206, url, responseHeaders: [{ name: "Content-Type", value: "video/mp4" }] };
  media.push(bg.context.classify(details));
  await bg.context.applyDetails(1, url);
  await bg.context.addMedia(1, bg.context.classify(details));
  assert.equal(row(url).size, 1048576);
  assert.equal((await download(url)).file_size, 1048576);
});

test("a preloaded media playlist supplies timing for its siblings when the master arrives later", async () => {
  const { row, playlist } = session({
    [master]: '#EXTM3U\n#EXT-X-STREAM-INF:AVERAGE-BANDWIDTH=800000,BANDWIDTH=1200000\nvideo.m3u8\n' +
      '#EXT-X-STREAM-INF:AVERAGE-BANDWIDTH=400000,BANDWIDTH=600000\nlow.m3u8\n',
    [video]: "#EXTM3U\n#EXTINF:12.5,\none.ts\n#EXT-X-ENDLIST\n",
  });
  await playlist(video);
  await playlist(master);
  assert.equal(row(video).size, 1250000);
  assert.equal(row(root + "low.m3u8").size, 625000);
});

test("DASH includes both tracks in the estimate or reports an unknown size", async () => {
  const url = root + "video.mpd";
  for (const rate of [128000, 0]) {
    const { media, bg, row, download } = session({
      [url]: '<MPD mediaPresentationDuration="PT12.5S"><Period>' +
        '<AdaptationSet mimeType="video/mp4"><Representation height="720" bandwidth="800000"/></AdaptationSet>' +
        '<AdaptationSet mimeType="audio/mp4"><Representation bandwidth="' + rate + '"/></AdaptationSet></Period></MPD>',
    });
    media.push({ kind: "dash", key: url, url });
    await bg.context.inspectManifest(1, url);
    const selected = url + "#height=720";
    const size = rate ? 1450000 : null;
    assert.equal(row(selected).size, size);
    assert.equal((await download(selected)).media.estimate, size);
  }
});

test("YouTube estimates use track durations and averages without turning estimated bytes into exact stream lengths", async () => {
  const { bg, download } = session();
  const sound = { itag: 140, mime: 'audio/mp4; codecs="mp4a.40.2"', audioDefault: true, size: 160000 };
  const clip = { itag: 137, mime: 'video/mp4; codecs="avc1.640028"', height: 1080, durationMs: 10250, averageBitrate: 800000, bitrate: 1200000 };
  const info = { videoId: "test-id", formats: [clip, sound], lengthSeconds: 10 };
  bg.get("youtube").set(1, { info, templates: [{ url: root + "stream", body: "AA==" }] });
  const [movie, music] = bg.context.youtubeItems(1);
  assert.equal(movie.size, 1185000);
  assert.match(movie.text, /~1\.13 MB to download/);
  assert.equal(music.size, sound.size);
  const sent = await download(movie.key);
  assert.equal(sent.media.estimate, movie.size);
  assert.equal(sent.youtube.video.size, null);
  assert.equal(sent.youtube.audio.size, sound.size);
  sound.size = null;
  assert.equal(bg.context.youtubeItems(1)[0].size, null);
});

test("partial and malformed HTTP responses cannot supply a whole-file length", () => {
  const { bg } = session();
  const length = bg.context.responseSize;
  assert.equal(length(206, null, "3000000"), null);
  assert.equal(length(206, "bytes 0-2999999/*", "3000000"), null);
  assert.equal(length(206, "bytes 0-2999999/2999999", "3000000"), null);
  assert.equal(length(206, "bytes 100-1/3000000", "3000000"), null);
  assert.equal(length(206, "bytes 10-20/3000000", "11"), 3000000);
  assert.equal(length(200, null, "3000000", "gzip"), null);
  assert.equal(length(200, null, "3000000", "identity", true), null);
  assert.equal(length(200, null, "999999999999999999999"), null);
  assert.equal(length(200, null, "3000000", "identity"), 3000000);
  assert.equal(bg.context.formatBytes(1179648), "1.12 MB", "desktop rounding at a tie");
});
