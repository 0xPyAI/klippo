"use strict";
const test = require("node:test");
const assert = require("node:assert/strict");
const head = require("../chromium/media_head.js");
const { loadBackground, plain, sleep } = require("./harness");
const m = require("./media");

/** Waits until `check()` gives a true value (at most 3 seconds). */
async function until(check) {
  for (let i = 0; i < 150; i++) {
    const value = check();
    if (value) return value;
    await sleep(20);
  }
  throw new Error("timed out");
}

const details = async (file, read) => head.mediaHeadDetails(new Uint8Array(file.subarray(0, head.HEAD_BYTES)), (read || m.reader(file)).read, file.length);

// ---------------------------------------------------------------------------
// media_head.js
// ---------------------------------------------------------------------------

test("MP4 with the index first: picture size, codecs, length, sound", async () => {
  const file = Buffer.concat([m.ftyp(), m.box("moov", m.mvhd(1000, 10000), m.videoTrack(), m.audioTrack()), m.box("mdat", Buffer.alloc(1000))]);
  const read = m.reader(file);
  assert.deepEqual(await details(file, read), {
    width: 1280, height: 720, videoCodec: "H.264", audioCodec: "AAC", hasVideo: true, hasAudio: true, duration: 10, encrypted: false,
  });
  assert.equal(read.reads, 0, "the first 64 KB were enough");
});

test("MP4 with the index after the media data", async () => {
  const file = Buffer.concat([m.ftyp(), m.box("mdat", Buffer.alloc(300 * 1024)), m.box("moov", m.mvhd(1000, 95000), m.videoTrack({ seconds: 95 }), m.audioTrack({ seconds: 95 }))]);
  const read = m.reader(file);
  const d = await details(file, read);
  assert.equal(d.height, 720);
  assert.equal(d.duration, 95);
  assert.equal(d.hasAudio, true);
  assert.equal(read.reads, 1, "one read at the index");
});

test("MP4 with a long first track: one more read finds the sound track", async () => {
  const long = m.box("stsz", Buffer.alloc(100 * 1024));
  const file = Buffer.concat([m.ftyp(), m.box("moov", m.mvhd(1000, 60000), m.videoTrack({ tables: [long] }), m.audioTrack()), m.box("mdat", Buffer.alloc(100))]);
  const read = m.reader(file);
  const d = await details(file, read);
  assert.equal(d.hasAudio, true);
  assert.equal(d.audioCodec, "AAC");
  assert.equal(read.reads, 1);
});

test("fragmented MP4 without sound (DASH style): the length comes from the segment index", async () => {
  const moov = m.box("moov", m.mvhd(1000, 0), m.box("mvex", m.box("trex", Buffer.alloc(24))), m.trak("vide", m.pictureEntry("vp09", 1920, 1080), { width: 1920, height: 1080, seconds: 0 }));
  const file = Buffer.concat([m.ftyp(), moov, m.sidx(3, 4), m.box("moof", Buffer.alloc(40)), m.box("mdat", Buffer.alloc(500))]);
  assert.deepEqual(await details(file), {
    width: 1920, height: 1080, videoCodec: "VP9", audioCodec: "", hasVideo: true, hasAudio: false, duration: 12, encrypted: false,
  });
});

test("an encrypted MP4 (DRM) is marked, a stream segment is not a file", async () => {
  const cenc = Buffer.concat([m.ftyp(), m.box("moov", m.mvhd(1000, 5000), m.trak("vide", m.pictureEntry("encv", 1280, 720), { width: 1280, height: 720 }))]);
  assert.equal((await details(cenc)).encrypted, true);
  const pssh = Buffer.concat([m.ftyp(), m.box("moov", m.mvhd(1000, 5000), m.box("pssh", Buffer.alloc(32)), m.videoTrack())]);
  assert.equal((await details(pssh)).encrypted, true);
  const segment = Buffer.concat([m.box("styp", "msdh"), m.box("moof", Buffer.alloc(40)), m.box("mdat", Buffer.alloc(100))]);
  assert.deepEqual(await details(segment), { segment: true });
  assert.equal(await details(Buffer.from("<!doctype html><html><body>Not found</body></html>")), null);
});

test("WebM: picture size, codecs and length; encrypted WebM is marked", async () => {
  assert.deepEqual(await details(m.webm()), {
    width: 1920, height: 1080, videoCodec: "VP9", audioCodec: "Opus", hasVideo: true, hasAudio: true, duration: 12, encrypted: false,
  });
  assert.equal((await details(m.webm({ encrypted: true }))).encrypted, true);
});

test("a cut or damaged file start gives no error", async () => {
  const mp4 = Buffer.concat([m.ftyp(), m.box("moov", m.mvhd(1000, 10000), m.videoTrack(), m.audioTrack())]);
  for (const file of [mp4, m.webm()]) {
    for (let n = 0; n <= file.length; n += 5) {
      const start = file.subarray(0, n);
      await head.mediaHeadDetails(new Uint8Array(start), async () => new Uint8Array(0), n);
      const bad = Buffer.from(file);
      bad[n % file.length] ^= 0xff;
      await head.mediaHeadDetails(new Uint8Array(bad), async () => new Uint8Array(0), bad.length);
    }
  }
});

// ---------------------------------------------------------------------------
// background.js
// ---------------------------------------------------------------------------

const EFG = Buffer.from(JSON.stringify({ vencode_tag: "dash_h264-basic-gen2_720p" })).toString("base64").replace(/=+$/, "");
const FILE = `https://video.example.net/o1/v/t2/f2/m69/abc.mp4?efg=${EFG}&_nc_ht=video.example.net&oh=00_AbC~dEf%3D&oe=6700`;

/** The response headers of one part of FILE that the player asked for. */
function partResponse(tabId, from, to, status = 206) {
  const headers = [{ name: "Content-Type", value: "video/mp4" }, { name: "Content-Length", value: String(to - from + 1) }];
  return { tabId, frameId: 0, type: "xmlhttprequest", method: "GET", url: `${FILE}&bytestart=${from}&byteend=${to}`, statusCode: status, responseHeaders: headers, documentUrl: "https://www.example.com/watch/1" };
}

test("an address keeps its parameters when the part is removed", () => {
  const bg = loadBackground();
  assert.equal(bg.context.mediaKey(`${FILE}&bytestart=0&byteend=999`), FILE);
  assert.equal(bg.context.mediaKey("https://cdn.example.com/v.mp4?range=0-1048575&sig=a~b"), "https://cdn.example.com/v.mp4?sig=a~b");
  assert.equal(bg.context.mediaKey("https://cdn.example.com/v.mp4?range=intro"), "https://cdn.example.com/v.mp4?range=intro");
  assert.equal(bg.context.mediaKey("https://cdn.example.com/v.mp4?bytestart=0&byteend=9"), "https://cdn.example.com/v.mp4");
  assert.equal(bg.context.mediaKey("https://cdn.example.com/v.mp4#t=10"), "https://cdn.example.com/v.mp4");
});

test("the parts of one file give one entry without the size of a part", () => {
  const bg = loadBackground();
  const first = plain(bg.context.classify(partResponse(7, 0, 1023)));
  const next = plain(bg.context.classify(partResponse(7, 1024, 1048575, 200)));
  assert.equal(first.key, FILE, "the first small part is not dropped");
  assert.equal(next.key, FILE);
  assert.equal(first.size, null);
  assert.equal(next.size, null, "1 MB is the part, not the file");
  assert.equal(next.qualityHint, "720p", "Facebook's vencode_tag");
  const total = partResponse(7, 0, 1023);
  total.responseHeaders.push({ name: "Content-Range", value: "bytes 0-1023/52428800" });
  assert.equal(bg.context.classify(total).size, 52428800, "Content-Range gives the file size");
});

test("picture heights named in addresses", () => {
  const bg = loadBackground();
  const q = (url) => bg.context.qualityFromUrl(url);
  assert.equal(q("https://cdn.example.com/videos/clip_720p.mp4"), 720);
  assert.equal(q("https://cdn.example.com/videos/1080p60/clip.mp4"), 1080);
  assert.equal(q("https://cdn.example.com/hls/720x1280/clip.mp4"), 720);
  assert.equal(q("https://v.redd.it/abc/DASH_480.mp4?source=fallback"), 480);
  assert.equal(q("https://cdn.example.com/item/1234p/clip.mp4"), 0, "not a known height");
  assert.equal(q("https://cdn.example.com/clip.mp4"), 0);
});

test("the list shows the picture size, codec, file size and length of a file the player loads in parts", async () => {
  const file = Buffer.concat([m.ftyp(), m.box("moov", m.mvhd(1000, 10000), m.videoTrack(), m.audioTrack()), m.box("mdat", Buffer.alloc(2 * 1024 * 1024))]);
  const net = m.server({ [FILE]: file });
  const bg = loadBackground({ fetch: net.fetch });
  const onHeaders = bg.listeners["webRequest.onHeadersReceived"][0];
  for (const [from, to] of [[0, 1023], [1024, 1048575], [1048576, 2097151]]) onHeaders(partResponse(7, from, to));
  const rows = await until(() => {
    const last = bg.sent(7).at(-1);
    return last && last.args[1].items.some((i) => i.text.includes("H.264")) && plain(last.args[1].items);
  });
  assert.equal(rows.length, 1, "one row for all parts");
  assert.equal(rows[0].text, `720p · H.264 · MP4 · ${bg.context.formatBytes(file.length)} · 0:10`);
  assert.equal(rows[0].size, file.length);
  assert.equal(rows[0].url, FILE, "the download gets the whole file");
  assert.ok(net.requests.length <= 2, `small requests only: ${net.requests.length}`);
  assert.equal(net.requests[0].init.headers.Range, "bytes=0-65535");
  assert.equal(net.requests[0].init.credentials, "include");
});

test("a file of a private window is read without the cookies of the normal windows", async () => {
  const file = Buffer.concat([m.ftyp(), m.box("moov", m.mvhd(1000, 10000), m.videoTrack()), m.box("mdat", Buffer.alloc(400 * 1024))]);
  const net = m.server({ [FILE]: file });
  const bg = loadBackground({ fetch: net.fetch, api: { "tabs.get": async (id) => ({ id, incognito: true, url: "https://www.example.com/", title: "" }) } });
  bg.listeners["webRequest.onHeadersReceived"][0](partResponse(9, 0, 1048575));
  await until(() => net.requests.length);
  assert.equal(net.requests[0].init.credentials, "omit");
});

test("a server that ignores the range is not read to the end", async () => {
  let pulled = 0;
  const fetch = async () => {
    const stream = new ReadableStream({
      pull(controller) {
        pulled += 65536;
        controller.enqueue(new Uint8Array(65536));
        if (pulled >= 10 * 1024 * 1024) controller.close();
      },
    });
    return new Response(stream, { status: 200, headers: { "content-length": String(10 * 1024 * 1024) } });
  };
  const bg = loadBackground({ fetch });
  const got = await bg.context.readRange("https://cdn.example.com/big.mp4", 0, 65536, false);
  assert.equal(got.bytes.length, 65536);
  assert.equal(got.size, 10 * 1024 * 1024);
  await sleep(50);
  assert.ok(pulled <= 4 * 65536, `bytes taken from the server: ${pulled}`);
  assert.equal(await bg.context.readRange("https://cdn.example.com/big.mp4", 65536, 65536, false), null, "no whole file for a later part");
});

test("separate audio is joined only to a video without sound", async () => {
  const video = (sound) => Buffer.concat([m.ftyp(), m.box("moov", m.mvhd(1000, 30000), m.videoTrack({ seconds: 30 }), ...(sound ? [m.audioTrack({ seconds: 30 })] : [])), m.box("mdat", Buffer.alloc(600 * 1024))]);
  // Sent as "video/mp4" with a name that does not say "audio": only its first bytes tell.
  const audio = Buffer.concat([m.ftyp(), m.box("moov", m.mvhd(1000, 30000), m.audioTrack({ seconds: 30 })), m.box("mdat", Buffer.alloc(400 * 1024))]);
  const files = {
    "https://cdn.example.com/a/silent.mp4": video(false),
    "https://cdn.example.com/a/track.mp4": audio,
    "https://cdn.example.com/b/full.mp4": video(true),
    "https://cdn.example.com/b/track.mp4": audio,
  };
  const bg = loadBackground({ fetch: m.server(files).fetch });
  const onHeaders = bg.listeners["webRequest.onHeadersReceived"][0];
  for (const [url, body] of Object.entries(files)) {
    onHeaders({ tabId: 3, frameId: 0, type: "media", method: "GET", url, statusCode: 200, documentUrl: "https://www.example.com/", responseHeaders: [{ name: "Content-Type", value: "video/mp4" }, { name: "Content-Length", value: String(body.length) }] });
  }
  const rows = await until(() => {
    const last = bg.sent(3).at(-1);
    const items = last && plain(last.args[1].items);
    return items && items.filter((i) => / · 0:30/.test(i.text)).length === 4 && items;
  });
  const text = (name) => rows.find((r) => r.url.endsWith(name)).text;
  assert.match(text("/a/silent.mp4"), /with audio$/);
  assert.match(text("/a/track.mp4"), /^Audio only · AAC · MP4/);
  assert.doesNotMatch(text("/b/full.mp4"), /with audio|no sound/);
  const lone = loadBackground({ fetch: m.server({ "https://cdn.example.com/c/silent.mp4": video(false) }).fetch });
  lone.listeners["webRequest.onHeadersReceived"][0]({ tabId: 4, frameId: 0, type: "media", method: "GET", url: "https://cdn.example.com/c/silent.mp4", statusCode: 200, documentUrl: "", responseHeaders: [{ name: "Content-Type", value: "video/mp4" }, { name: "Content-Length", value: String(video(false).length) }] });
  const alone = await until(() => {
    const last = lone.sent(4).at(-1);
    return last && last.args[1].items[0].text.includes("0:30") && last.args[1].items[0].text;
  });
  assert.match(alone, /no sound in this video$/);
});

test("the same HLS playlist in two tabs gives the qualities in both", async () => {
  const MASTER = "https://cdn.example.com/hls/master.m3u8";
  const text = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=800000,RESOLUTION=640x360\nlow/index.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=2500000,RESOLUTION=1280x720\nmid/index.m3u8\n";
  const net = m.server({ [MASTER]: Buffer.from(text) });
  const bg = loadBackground({ fetch: net.fetch });
  const onHeaders = bg.listeners["webRequest.onHeadersReceived"][0];
  for (const tabId of [1, 2]) {
    onHeaders({ tabId, frameId: 0, type: "xmlhttprequest", method: "GET", url: MASTER, statusCode: 200, documentUrl: "https://www.example.com/", responseHeaders: [{ name: "Content-Type", value: "application/vnd.apple.mpegurl" }] });
  }
  for (const tabId of [1, 2]) {
    const rows = await until(() => {
      const last = bg.sent(tabId).at(-1);
      return last && last.args[1].items.length === 2 && plain(last.args[1].items);
    });
    assert.deepEqual(rows.map((r) => r.text.split(" · ")[0]), ["720p", "360p"], `tab ${tabId}`);
  }
});
