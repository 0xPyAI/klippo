// Small MP4 and WebM files for the tests, and a fake server for them.
"use strict";

const bytes = (p) => (Buffer.isBuffer(p) ? p : typeof p === "string" ? Buffer.from(p, "latin1") : Buffer.from(p));
const be16 = (n) => [(n >> 8) & 255, n & 255];
const be32 = (n) => [(n >>> 24) & 255, (n >>> 16) & 255, (n >>> 8) & 255, n & 255];

// ---- MP4 ----

function box(type, ...parts) {
  const body = Buffer.concat(parts.map(bytes));
  return Buffer.concat([Buffer.from(be32(8 + body.length)), Buffer.from(type, "latin1"), body]);
}
const fullBox = (version = 0) => [version, 0, 0, 0];
const mvhd = (scale, duration) => box("mvhd", fullBox(), be32(0), be32(0), be32(scale), be32(duration), Buffer.alloc(80));
const tkhd = (width, height) => box("tkhd", fullBox(), Buffer.alloc(72), be32(width * 65536), be32(height * 65536));
const mdhd = (scale, duration) => box("mdhd", fullBox(), be32(0), be32(0), be32(scale), be32(duration), be32(0));
const hdlr = (kind) => box("hdlr", fullBox(), be32(0), kind, Buffer.alloc(13));
const pictureEntry = (type, width, height) => box(type, Buffer.alloc(6), be16(1), Buffer.alloc(16), be16(width), be16(height), Buffer.alloc(50));
const soundEntry = (type) => box(type, Buffer.alloc(6), be16(1), Buffer.alloc(20));

/** A track: "vide" or "soun", its sample entry, and extra boxes in its sample table. */
function trak(kind, entry, { width = 0, height = 0, seconds = 10, tables = [] } = {}) {
  const stbl = box("stbl", box("stsd", fullBox(), be32(1), entry), ...tables);
  return box("trak", tkhd(width, height), box("mdia", mdhd(1000, seconds * 1000), hdlr(kind), box("minf", stbl)));
}
const ftyp = () => box("ftyp", "isom", be32(512), "isomiso2avc1mp41");
const videoTrack = (opts = {}) => trak("vide", pictureEntry(opts.codec || "avc1", 1280, 720), { width: 1280, height: 720, ...opts });
const audioTrack = (opts = {}) => trak("soun", soundEntry(opts.codec || "mp4a"), opts);

/** A segment index (sidx) with `count` parts of `seconds` each. */
function sidx(count, seconds, scale = 90000) {
  const refs = [];
  for (let i = 0; i < count; i++) refs.push(be32(100000), be32(seconds * scale), be32(0x90000000));
  return box("sidx", fullBox(), be32(1), be32(scale), be32(0), be32(0), be16(0), be16(count), ...refs);
}

// ---- WebM (EBML) ----

function ebmlSize(n) {
  const b = Buffer.alloc(8);
  b[0] = 0x01;
  let v = n;
  for (let i = 7; i >= 1; i--) {
    b[i] = v & 255;
    v = Math.floor(v / 256);
  }
  return b;
}
const element = (id, ...parts) => {
  const body = Buffer.concat(parts.map(bytes));
  return Buffer.concat([Buffer.from(id), ebmlSize(body.length), body]);
};
const uintElement = (id, n) => {
  const out = [];
  for (let v = n; v > 0; v = Math.floor(v / 256)) out.unshift(v & 255);
  return element(id, out.length ? out : [0]);
};
const floatElement = (id, f) => {
  const b = Buffer.alloc(8);
  b.writeDoubleBE(f);
  return element(id, b);
};

/** A WebM file: VP9 1920x1080 and Opus, 12 seconds; the Segment has an unknown size. */
function webm({ encrypted = false } = {}) {
  const encryption = encrypted ? [element([0x6d, 0x80], element([0x62, 0x40], element([0x50, 0x35], uintElement([0x47, 0xe1], 5))))] : [];
  const video = element([0xae], uintElement([0x83], 1), element([0x86], "V_VP9"), element([0xe0], uintElement([0xb0], 1920), uintElement([0xba], 1080)), ...encryption);
  const audio = element([0xae], uintElement([0x83], 2), element([0x86], "A_OPUS"));
  return Buffer.concat([
    element([0x1a, 0x45, 0xdf, 0xa3], element([0x42, 0x82], "webm")),
    Buffer.from([0x18, 0x53, 0x80, 0x67, 0x01, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff]),
    element([0x15, 0x49, 0xa9, 0x66], uintElement([0x2a, 0xd7, 0xb1], 1000000), floatElement([0x44, 0x89], 12000)),
    element([0x16, 0x54, 0xae, 0x6b], video, audio),
    element([0x1f, 0x43, 0xb6, 0x75], Buffer.alloc(64)),
  ]);
}

// ---- a server ----

/** A fetch() that serves `files` (address -> Buffer) and answers Range requests like a CDN. */
function server(files) {
  const requests = [];
  const fetch = async (url, init = {}) => {
    requests.push({ url, init });
    const body = files[url];
    if (!body) return new Response("not found", { status: 404 });
    const range = /bytes=(\d+)-(\d*)/.exec((init.headers || {}).Range || "");
    if (!range) return new Response(body, { status: 200, headers: { "content-length": String(body.length) } });
    const from = Number(range[1]);
    const to = Math.min(range[2] ? Number(range[2]) : body.length - 1, body.length - 1);
    return new Response(body.subarray(from, to + 1), { status: 206, headers: { "content-range": `bytes ${from}-${to}/${body.length}` } });
  };
  return { fetch, requests };
}

/** A reader for media_head.js over a Buffer; it counts the reads. */
function reader(file, size = 64 * 1024) {
  const counter = { reads: 0 };
  counter.read = async (offset) => {
    counter.reads++;
    return new Uint8Array(file.subarray(offset, offset + size));
  };
  return counter;
}

module.exports = { box, mvhd, ftyp, trak, videoTrack, audioTrack, pictureEntry, soundEntry, sidx, webm, server, reader };
