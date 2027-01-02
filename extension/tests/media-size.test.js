"use strict";
const test = require("node:test");
const assert = require("node:assert/strict");
const { loadBackground } = require("./harness");
const { server } = require("./media");

const root = "https://cdn.example.org/";
const master = root + "index.m3u8";
const video = root + "video.m3u8";
const audio = root + "audio.m3u8";

function session(files = {}, config = {}) {
  const net = server(files);
  let sent;
  const bg = loadBackground({
    fetch: net.fetch,
    api: {
      "runtime.sendNativeMessage": async (_host, msg) => {
        if (msg.action === "config") return { status: "ok", ...await config };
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
  async function download(url, audioId) {
    const result = await bg.context.downloadMedia(1, url, undefined, undefined, false, audioId);
    assert.equal(result.ok, true, result.error);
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

test("HLS adds the byte ranges of the preferred language only", async () => {
  const es = root + "es.m3u8";
  const ranged = bytes => "#EXTM3U\n#EXTINF:8,\n#EXT-X-BYTERANGE:" + bytes + "@0\nclip.ts\n#EXT-X-ENDLIST\n";
  for (const [languages, selected, bytes] of [[["es"], es, 1200000], [["it"], audio, 1100000]]) {
    const { playlist, row, download } = session({
      [master]: '#EXTM3U\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="a",URI="audio.m3u8",LANGUAGE="en",DEFAULT=YES\n' +
        '#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="a",URI="es.m3u8",LANGUAGE="es"\n' +
        '#EXT-X-STREAM-INF:RESOLUTION=1280x720,AUDIO="a",BANDWIDTH=2000000\nvideo.m3u8\n',
      [audio]: ranged(100000), [es]: ranged(200000), [video]: ranged(1000000),
    }, { audio_languages: languages });
    for (const url of [master, audio, es, video]) await playlist(url);
    assert.equal(row(video).size, bytes);
    const sent = await download(video);
    assert.equal(sent.audio_url, selected);
    assert.equal(sent.media.estimate, bytes);
  }
});

test("saving a site language immediately changes HLS audio and DASH estimates without reloading manifests", async () => {
  const es = root + "es.m3u8";
  const dash = root + "language.mpd";
  const ranged = bytes => "#EXTM3U\n#EXTINF:8,\n#EXT-X-BYTERANGE:" + bytes + "@0\nclip.ts\n#EXT-X-ENDLIST\n";
  const { bg, media, row, playlist, download, requests } = session({
    [master]: '#EXTM3U\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="a",URI="audio.m3u8",LANGUAGE="en",DEFAULT=YES\n' +
      '#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="a",URI="es.m3u8",LANGUAGE="es"\n' +
      '#EXT-X-STREAM-INF:RESOLUTION=1280x720,AUDIO="a",BANDWIDTH=2000000\nvideo.m3u8\n',
    [audio]: ranged(100000), [es]: ranged(200000), [video]: ranged(1000000),
    [dash]: '<MPD mediaPresentationDuration="PT8S"><Period>' +
      '<AdaptationSet mimeType="video/mp4"><Representation height="720" bandwidth="800000"/></AdaptationSet>' +
      '<AdaptationSet mimeType="audio/mp4" lang="en"><Role value="main"/><Representation bandwidth="64000"/></AdaptationSet>' +
      '<AdaptationSet mimeType="audio/mp4" lang="es"><Representation bandwidth="128000"/></AdaptationSet>' +
      '</Period></MPD>',
  }, { extension_build: 12, audio_languages: ["en"] });
  for (const url of [master, audio, es, video]) await playlist(url);
  media.push({ kind: "dash", key: dash, url: dash });
  await bg.context.inspectManifest(1, dash);
  const key = dash + "#height=720";
  const before = requests.length;
  assert.equal(row(key).size, 864000);
  assert.equal(row(video).size, 1100000);
  const edit = preset => bg.context.handleMessage({ type: "save-preset", host: "example.com", tabId: 1, preset }, {});
  const saved = await edit({ quality: "Hd", format: "Any", languages: "es" });
  assert.equal(saved.ok, true);
  assert.equal(saved.items.find(item => item.url === key).size, 928000);
  assert.equal(saved.items.find(item => item.url === video).size, 1200000);
  const sent = await download(video);
  assert.equal(sent.audio_url, es);
  assert.equal(sent.media.estimate, 1200000);
  assert.equal(sent.media.expects_audio, true);
  assert.equal((await edit(null)).ok, true);
  assert.equal(row(key).size, 864000);
  assert.equal(row(video).size, 1100000);
  assert.equal(requests.length, before);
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

test("HLS audio never supplies a video's duration or container, regardless of request order", async () => {
  const low = root + "low.m3u8";
  const files = {
    [master]: '#EXTM3U\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="a",URI="audio.m3u8",DEFAULT=YES\n' +
      '#EXT-X-STREAM-INF:AVERAGE-BANDWIDTH=1000000,BANDWIDTH=1500000,AUDIO="a"\nvideo.m3u8\n' +
      '#EXT-X-STREAM-INF:AVERAGE-BANDWIDTH=500000,BANDWIDTH=750000,AUDIO="a"\nlow.m3u8\n',
    [video]: "#EXTM3U\n#EXTINF:6,\na.ts\n#EXTINF:6,\nb.ts\n#EXT-X-ENDLIST\n",
    [low]: "#EXTM3U\n#EXTINF:6,\nc.ts\n#EXTINF:6,\nd.ts\n#EXT-X-ENDLIST\n",
    [audio]: '#EXTM3U\n#EXT-X-MAP:URI="sound.mp4"\n#EXTINF:11.5,\nsound.m4s\n#EXT-X-ENDLIST\n',
  };
  for (const order of [[master, audio, video], [master, video, audio], [audio, master, video], [video, audio, master]]) {
    const { row, playlist, media, download } = session(files);
    for (const url of order) {
      await playlist(url);
      if (url === audio && !order.slice(0, order.indexOf(url)).includes(video)) {
        assert.equal(row(low)?.size ?? null, null, "audio alone cannot tell us the video length");
      }
    }
    assert.equal(row(low).size, 750000);
    assert.equal(media.find(m => m.url === low).fmp4, false);
    assert.equal(media.find(m => m.url === audio).duration, 11.5);
    assert.equal((await download(low)).media.estimate, 750000);
    await playlist(low);
    assert.equal(row(low).size, 750000);
  }
});

test("DASH WebM presets preserve sound and only send the format choice to compatible hosts", async () => {
  const url = root + "mixed.mpd";
  for (const [build, compatible] of [[12, true], [12, false], [0, true]]) {
    const { bg, media, download } = session({
      [url]: '<MPD mediaPresentationDuration="PT8S"><Period>' +
        '<AdaptationSet mimeType="video/mp4"><Representation height="720" bandwidth="800000"/></AdaptationSet>' +
        '<AdaptationSet mimeType="audio/mp4"><Representation bandwidth="64000"/></AdaptationSet>' +
        '<AdaptationSet mimeType="video/webm"><Representation height="720" bandwidth="650000"/></AdaptationSet>' +
        (compatible ? '<AdaptationSet mimeType="audio/webm"><Representation bandwidth="96000"/></AdaptationSet>' : "") +
        '</Period></MPD>',
    }, { extension_build: build, site_presets: build ? { "example.com": { quality: "Hd", format: "Webm" } } : {} });
    media.push({ kind: "dash", key: url, url });
    await bg.context.inspectManifest(1, url);
    const { items } = await bg.context.handleMessage({ type: "get-media", tabId: 1 }, {});
    const webm = !!build && compatible;
    assert.equal(items.length, webm ? 2 : 1);
    assert.equal(items[0].key, url + "#height=720" + (webm ? "&format=webm" : ""));
    assert.equal(items[0].size, webm ? 746000 : 864000);
    const msg = await download(items[0].key);
    assert.equal(msg.url, items[0].key);
    assert.equal(msg.media.expects_audio, true);
    assert.equal(msg.filename.endsWith(webm ? ".webm" : ".mp4"), true);
  }
});

test("DASH estimates the main audio track before considering a larger alternative", async () => {
  const url = root + "renditions.mpd";
  const { media, bg, row, download } = session({
    [url]: '<MPD mediaPresentationDuration="PT60S"><Period>' +
      '<AdaptationSet mimeType="video/mp4"><Representation height="720" bandwidth="800000"/></AdaptationSet>' +
      '<AdaptationSet mimeType="audio/mp4" lang="fr" codecs="mp4a.40.2"><Role value="alternate"/><Representation bandwidth="256000"/></AdaptationSet>' +
      '<AdaptationSet mimeType="audio/mp4" lang="en" codecs="mp4a.40.2"><Role value="main"/><Representation bandwidth="64000"/></AdaptationSet>' +
      '</Period></MPD>',
  });
  media.push({ kind: "dash", key: url, url });
  await bg.context.inspectManifest(1, url);
  const key = url + "#height=720";
  assert.equal(row(key).size, 6480000);
  assert.equal((await download(key)).media.estimate, 6480000);
});

test("DASH matches the configured language and falls back to the default role, codec and rate", async () => {
  const url = root + "localized.mpd";
  for (const [languages, expected] of [[["de"], 160000], [["german"], 160000], [["it", "deu"], 160000],
    [["en:description"], 96000], [["en"], 128000], [["en-US"], 320000], [["it"], 128000], [[], 128000]]) {
    const { bg, media, row, download } = session({
      [url]: "<MPD mediaPresentationDuration='PT8S'><Period>" +
        "<AdaptationSet mimeType='video/mp4'><Representation height='720' bandwidth='800000'/></AdaptationSet>" +
        "<AdaptationSet mimeType='audio/mp4' lang='en'><Role value='main'/>" +
        "<Representation codecs='ac-3' bandwidth='512000'/><Representation codecs='mp4a.40.2' bandwidth='128000'/></AdaptationSet>" +
        "<AdaptationSet mimeType='audio/mp4' lang='deu'><Role value='dub'/>" +
        "<Representation codecs='mp4a' bandwidth='64000'/><Representation codecs='mp4a' bandwidth='160000'/></AdaptationSet>" +
        "<AdaptationSet mimeType='audio/mp4' lang='en'><Role value='description'/><Representation bandwidth='96000'/></AdaptationSet>" +
        "<AdaptationSet mimeType='audio/mp4' lang='en-US'><Representation codecs='mp4a' bandwidth='320000'/></AdaptationSet>" +
        "<AdaptationSet mimeType='audio/webm' lang='it'><Representation bandwidth='192000'/></AdaptationSet>" +
        "</Period></MPD>",
    }, { audio_languages: languages });
    media.push({ kind: "dash", key: url, url });
    await bg.context.inspectManifest(1, url);
    const key = url + "#height=720";
    assert.equal(row(key).size, 800000 + expected, languages.join(","));
    assert.equal((await download(key)).media.estimate, row(key).size);
  }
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

test("YouTube sends each language's compatible size without changing exact stream lengths", async () => {
  const config = new Promise(resolve => setImmediate(() => resolve({ audio_languages: ["portuguese"] })));
  const { bg, download } = session({}, config);
  const clip = { itag: 137, mime: 'video/mp4; codecs="avc1.640028"', height: 1080, size: 10000000 };
  const en = { itag: 140, mime: 'audio/mp4; codecs="mp4a.40.2"', audioDefault: true, audioTrackId: "en.1", size: 1000000 };
  const pt = { ...en, audioDefault: false, audioTrackId: "pt-BR.2", xtags: "pt", size: null, averageBitrate: 160000 };
  const opus = { ...pt, itag: 251, mime: 'audio/webm; codecs="opus"', size: 3000000 };
  const info = { videoId: "test-id", formats: [clip, en, pt, opus], lengthSeconds: 100 };
  await bg.context.handleMessage({ type: "youtube-info", info }, { tab: { id: 1 } });
  bg.get("youtube").get(1).templates = [{ url: root + "stream", body: "AA==" }];
  const [movie, music] = bg.context.youtubeItems(1);
  assert.equal(movie.size, 12000000);
  assert.equal(music.size, 2000000);
  const sent = await download(movie.key);
  assert.equal(sent.media.estimate, movie.size);
  assert.equal(sent.youtube.audio.xtags, "pt");
  assert.equal(sent.youtube.audio.size, null);
  assert.equal(sent.youtube.audio_tracks[0].download_estimate, 11000000);
  assert.equal(sent.youtube.audio_tracks[1].download_estimate, 12000000);
  assert.equal((await download(music.key)).youtube.audio_tracks[1].download_estimate, 2000000);
  clip.itag = 248;
  clip.mime = 'video/webm; codecs="vp9"';
  const webm = bg.context.youtubeItems(1)[0];
  assert.equal(webm.size, 13000000);
  const webmSpec = (await download(webm.key)).youtube;
  assert.equal(webmSpec.audio.itag, 251);
  assert.equal(webmSpec.audio_tracks[0].download_estimate, null);
  assert.equal(webmSpec.audio_tracks[1].download_estimate, webm.size);
});

test("partial and malformed HTTP responses cannot supply a whole-file length", () => {
  const { bg } = session();
  const length = bg.context.responseSize;
  assert.equal(length(206, null, "3000000"), null);
  assert.equal(length(206, "bytes 0-2999999/*", "3000000"), null);
  assert.equal(length(206, "bytes 0-2999999/2999999", "3000000"), null);
  assert.equal(length(206, "bytes 100-1/3000000", "3000000"), null);
  assert.equal(length(206, "bytes 10-20/3000000", "11"), 3000000);
  assert.equal(length(206, "Bytes 10-20/3000000", "11"), 3000000);
  assert.equal(length(206, "bytes 10-20/3000000", "10"), null);
  assert.equal(length(206, "bytes10-20/3000000", "11"), null);
  assert.equal(length(200, null, "3000000", "gzip"), null);
  assert.equal(length(200, null, "3000000", "identity", true), null);
  assert.equal(length(200, null, "999999999999999999999"), null);
  assert.equal(length(200, null, "3000000", "identity"), 3000000);
  assert.equal(bg.context.formatBytes(1179648), "1.12 MB", "desktop rounding at a tie");
});

test("a second lesson in the same directory cannot supply the larger but unrelated soundtrack", async () => {
  const { media, row, download } = session();
  const video = { key: root + "lesson-a.mp4", url: root + "lesson-a.mp4", frames: [0], kind: "file",
    mime: "video/mp4", hasAudio: false, duration: 12, size: 800000 };
  const audio = (name, duration, size, frame = 0) => ({ key: root + name, url: root + name, frames: [frame],
    kind: "file", mime: "audio/mp4", hasAudio: true, duration, size });
  const matching = audio("lesson-a.m4a", 12.03, 100000);
  media.push(video, matching, audio("lesson-b.m4a", 75, 650000), audio("lesson-a.m4a?different", 12, 350000, 1));
  assert.equal(row(video.url).size, 900000);
  assert.equal((await download(video.url)).audio_url, matching.url);
  media.splice(1, 1);
  assert.doesNotMatch(row(video.url).text, /with audio/);
  media[1].duration = 12;
  assert.doesNotMatch(row(video.url).text, /with audio/, "equal durations cannot override different lesson names");
  media[1].duration = 75;
  media.push(audio("english.m4a", 12, 200000), audio("other.m4a", 12, 500000));
  assert.doesNotMatch(row(video.url).text, /with audio/);
  media.push(matching);
  assert.equal(row(video.url).size, 900000);
});

test("several silent videos cannot share an unidentified soundtrack or inherit an incompatible container", () => {
  const { media, row } = session();
  const video = { kind: "file", mime: "video/mp4", hasAudio: false, duration: 15, frames: [1] };
  const one = root + "one.mp4";
  media.push({ ...video, key: one, url: one }, { ...video, key: root + "two.mp4", url: root + "two.mp4" },
    { kind: "file", key: root + "track.m4a", url: root + "track.m4a", mime: "audio/mp4", duration: 15 },
    { kind: "file", key: root + "one.webm", url: root + "one.webm", mime: "audio/webm", duration: 15 });
  assert.doesNotMatch(row(one).text, /with audio/);
});

test("split tracks check lesson and asset IDs without comparing rotating signatures or track IDs", async () => {
  for (const [query, match] of [["lessonId=A&sig=other&trackId=2", true], ["lesson_id=B", false],
    ["LESSON-ID=A&asset_id=other", false], ["lesson=A&lesson=B", false]]) {
    const { media, row, download } = session();
    const v = root + "video.mp4?lessonId=A&assetId=12&sig=v&trackId=1";
    const a = root + "audio.m4a?" + query;
    media.push({ key: v, url: v, kind: "file", mime: "video/mp4", hasAudio: false, duration: 12, size: 800000, frames: [0] },
      { key: a, url: a, kind: "file", mime: "audio/mp4", hasAudio: true, duration: 12, size: 100000, frames: [0] });
    assert.equal(row(v).size, match ? 900000 : 800000, query);
    assert.equal((await download(v)).audio_url === a, match, query);
  }
});

test("changed HLS headers count once per used section, old desktop builds cannot discard the first header", async () => {
  const text = '#EXTM3U\n#EXT-X-MAP:URI="unused"\n#EXT-X-MAP:URI="a.mp4",BYTERANGE="1024@0"\n' +
    '#EXTINF:2,\n#EXT-X-BYTERANGE:200000@1024\na.mp4\n#EXT-X-MAP:BYTERANGE="1024@0",URI="./a.mp4"\n' +
    '#EXTINF:3,\n#EXT-X-BYTERANGE:300000\na.mp4\n#EXT-X-DISCONTINUITY\n#EXT-X-MAP:URI="b.mp4",BYTERANGE="2048@0"\n' +
    '#EXTINF:4,\n#EXT-X-BYTERANGE:600000@2048\nb.mp4\n#EXT-X-MAP:URI="trailing"\n#EXT-X-ENDLIST';
  for (const build of [2026122902, 2026122903]) {
    const { playlist, row, download, bg } = session({ [video]: text }, { extension_build: build });
    await playlist(video);
    assert.equal(row(video).size, 1103072);
    if (build < 2026122903) {
      assert.equal(row(video).disabled, true);
      assert.match(row(video).note, /Update Klippo/);
      assert.equal((await bg.context.downloadMedia(1, video)).ok, false);
    } else {
      assert.equal(row(video).disabled, false);
      assert.equal((await download(video)).media.estimate, 1103072);
    }
  }
  const unknown = session({ [video]: text.replaceAll(',BYTERANGE="1024@0"', "") }, { extension_build: 2026122903 });
  await unknown.playlist(video);
  assert.equal(unknown.row(video).size, null);
});

test("changes during browser authorization cannot send stale tracks or a newly unsupported audio playlist", async () => {
  for (const mode of ["file", "hls", "sections"]) {
    const v = root + "video.mp4?lesson=A";
    const a = root + "audio.m4a?lesson=A";
    const entry = mode === "file"
      ? { key: v, url: v, kind: "file", mime: "video/mp4", hasAudio: false, frames: [0], duration: 12 }
      : { key: video, url: video, kind: "hls", audioUrl: audio };
    const companion = mode === "file"
      ? { key: a, url: a, kind: "file", mime: "audio/mp4", hasAudio: true, frames: [0], duration: 12 }
      : { key: audio, url: audio, kind: "hls", audioOnly: true };
    let changed = false, sent = 0;
    const bg = loadBackground({ api: {
      "cookies.getAll": async () => {
        changed = true;
        if (mode === "file") companion.url = root + "audio.m4a?lesson=B";
        else if (mode === "hls") entry.audioUrl = root + "new.m3u8";
        else companion.hlsSections = true;
        return [];
      },
      "runtime.sendNativeMessage": async (_host, msg) => {
        if (msg.action === "download") sent++;
        return { status: "ok", extension_build: 2026122902 };
      },
    } });
    bg.get("media").set(1, [entry, companion]);
    assert.equal(bg.context.mediaSize(entry, 1).audioUrl, companion.url, mode);
    const result = await bg.context.downloadMedia(1, entry.key);
    assert.equal(changed, true, mode);
    assert.equal(result.ok, false, mode);
    assert.equal(sent, 0, mode);
    assert.match(result.error, mode === "sections" ? /Update Klippo/ : /tracks changed/, mode);
  }
});

test("same-folder players pair only their identified audio, even with equal durations and filenames", async () => {
  for (const stem of ["", "lesson-"]) {
    const { media, row, download } = session();
    const track = (id, sound) => {
      const url = root + stem + (sound ? "audio.m4a" : "video.mp4") + (id ? "?lesson=" + id : "");
      return { key: url, url, kind: "file", mime: sound ? "audio/mp4" : "video/mp4", hasAudio: sound,
        duration: 12, size: sound ? 100000 : 800000, frames: [0] };
    };
    const v1 = track("one", false), v2 = track("two", false);
    const a1 = track("one", true), a2 = track("two", true);
    media.push(v1, v2, track("", true));
    for (const v of [v1, v2]) assert.doesNotMatch(row(v.url).text, /with audio/, v.url);
    media.splice(2, 1, a2, a1);
    assert.equal((await download(v1.url)).audio_url, a1.url);
    assert.equal((await download(v2.url)).audio_url, a2.url);
  }
});

test("recording, course and file identities cannot be overridden by equal track durations", async () => {
  for (const id of ["recordingId", "course_id", "file-id", "moduleId", "resourceId", "objectId", "entry_id", "id", "v"]) {
    const { media, row, download } = session();
    const v = root + "video.mp4?" + id + "=A&sig=one", a = root + "audio.m4a?" + id + "=B&sig=two";
    media.push({ key: v, url: v, kind: "file", mime: "video/mp4", hasAudio: false, duration: 12, size: 800000, frames: [0] },
      { key: a, url: a, kind: "file", mime: "audio/mp4", hasAudio: true, duration: 12, size: 100000, frames: [0] });
    assert.equal(row(v).size, 800000, id);
    assert.equal((await download(v)).audio_url, "", id);
    media[1].url = a.replace("=B", "=A");
    assert.equal(row(v).size, 900000, id);
  }
});

test("HLS prefers normal audio in any order and manual choices pin the correct size and companion", async () => {
  const ad = root + "description.m3u8", tamil = root + "ta.m3u8";
  const ranged = bytes => "#EXTM3U\n#EXT-X-TARGETDURATION:8\n#EXTINF:8,\n#EXT-X-BYTERANGE:" + bytes + "@0\nclip.ts\n#EXT-X-ENDLIST\n";
  const lines = [
    '#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="a",NAME="English",LANGUAGE="en",DEFAULT=YES,CHARACTERISTICS="public.accessibility.describes-video",URI="description.m3u8"',
    '#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="a",NAME="English",LANGUAGE="en",URI="audio.m3u8"',
    '#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="a",NAME="Tamil",LANGUAGE="ta",URI="ta.m3u8"',
    '#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="a",NAME="French",LANGUAGE="fr"',
  ];
  for (const [languages, expected] of [[[], audio], [["en"], audio], [["en:description"], ad], [["ta"], tamil]]) {
    const x = session({
      [master]: "#EXTM3U\n" + lines.join("\n") + '\n#EXT-X-STREAM-INF:RESOLUTION=1280x720,AUDIO="a",BANDWIDTH=2000000\nvideo.m3u8\n',
      [video]: ranged(1000000), [audio]: ranged(100000), [ad]: ranged(140000), [tamil]: ranged(130000),
    }, { audio_languages: languages, extension_build: 2027010201 });
    for (const url of [master, video, audio, ad, tamil]) await x.playlist(url);
    const row = x.row(video);
    assert.equal(row.tracks.length, 4);
    assert.doesNotMatch(JSON.stringify(row.tracks), /https:|\.m3u8/);
    assert.equal((await x.download(video)).audio_url, expected);
    const regular = row.tracks.find(t => t.label === "English");
    const descriptive = row.tracks.find(t => t.label.includes("description"));
    assert.equal(regular.size, 1100000);
    assert.equal(descriptive.size, 1140000);
    for (const [track, target] of [[regular, audio], [descriptive, ad], [row.tracks.find(t => t.label === "French"), ""]]) {
      const sent = await x.download(video, track.id);
      assert.equal(sent.audio_url, target);
      assert.equal(sent.url, video + "#klippo-audio=" + (target ? "selected" : "embedded"));
      assert.equal(sent.master_url, master);
      assert.equal(sent.media.estimate, track.size);
    }
    assert.equal((await x.bg.context.downloadMedia(1, video, "", "", false, "https://unlisted.example/file")).ok, false);
    const stale = row.tracks.find(t => t.label === "Tamil").id;
    x.media.find(m => m.key === master).audioGroups.a = [];
    assert.equal((await x.bg.context.downloadMedia(1, video, "", "", false, stale)).ok, false);
    lines.reverse();
  }
});

test("manual HLS preserves an explicit pair on older desktops and refuses a newly protected companion", async () => {
  const x = session({
    [master]: '#EXTM3U\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="g",LANGUAGE="en",NAME="English",DEFAULT=YES\n' +
      '#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="g",LANGUAGE="ta",NAME="Tamil",URI="audio.m3u8"\n' +
      '#EXT-X-STREAM-INF:RESOLUTION=640x360,AUDIO="g",BANDWIDTH=800000\nvideo.m3u8\n',
  }, { audio_languages: ["en"], extension_build: 2026122502 });
  await x.playlist(master);
  const ta = x.row(video).tracks.find(t => t.label === "Tamil");
  const sent = await x.download(video, ta.id);
  assert.equal(sent.master_url, "");
  assert.equal(sent.url, video);
  assert.equal(sent.audio_url, audio);
  x.media.push({ key: audio, url: audio, kind: "hls", encrypted: true, audioOnly: true, parent: master });
  assert.equal(x.row(video).tracks.find(t => t.id === ta.id).disabled, true);
  x.bg.get("recentSends").clear();
  const result = await x.bg.context.downloadMedia(1, video, "", "", false, ta.id);
  assert.equal(result.ok, false);
  assert.match(result.error, /protected/);
});

test("DASH collapses multiple bitrates in each mix and sends the selected language and role", async () => {
  const dash = root + "language.mpd";
  const x = session({ [dash]: '<MPD mediaPresentationDuration="PT8S"><Period>' +
    '<AdaptationSet mimeType="video/mp4"><Representation height="720" bandwidth="800000"/></AdaptationSet>' +
    '<AdaptationSet mimeType="audio/mp4" lang="en"><Role value="main"/><Representation bandwidth="64000"/></AdaptationSet>' +
    '<AdaptationSet mimeType="audio/mp4" lang="ta"><Representation bandwidth="128000"/><Representation bandwidth="64000"/></AdaptationSet>' +
    '<AdaptationSet mimeType="audio/mp4" lang="en"><Role value="commentary"/><Representation bandwidth="96000"/></AdaptationSet>' +
    '</Period></MPD>',
  }, { extension_build: 2027010201, audio_languages: ["en"] });
  x.media.push({ kind: "dash", key: dash, url: dash });
  await x.bg.context.inspectManifest(1, dash);
  const key = dash + "#height=720";
  const row = x.row(key);
  assert.equal(row.tracks.length, 3);
  for (const [which, ending, size] of [["Tamil", "ta:", 928000], ["commentary", "en:commentary", 896000]]) {
    const track = row.tracks.find(t => t.label.includes(which));
    assert.equal(track.size, size);
    const sent = await x.download(key, track.id);
    assert.equal(sent.url, key + "&audio=" + ending);
    assert.equal(sent.media.estimate, size);
  }
});
