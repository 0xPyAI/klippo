// Reads the details of a video or audio file from its first bytes: the size of
// the picture, the codecs, the length, whether it has sound, and whether it is
// encrypted (DRM). background.js shows them in the list of streams, for
// example "720p · H.264 · MP4 · 45.3 MB · 3:12". It reads MP4 (also
// fragmented MP4 and MOV) and WebM (Matroska); other formats give null.
(() => {
  // background.js reads this much of a file at a time.
  const HEAD_BYTES = 64 * 1024;
  // Extra reads for one MP4 file (its index after the media data, or a long first track).
  const MAX_READS = 4;

  const MP4_CODECS = {
    avc1: "H.264", avc3: "H.264", hvc1: "HEVC", hev1: "HEVC", dvh1: "HEVC", dvhe: "HEVC", av01: "AV1",
    vp09: "VP9", vp08: "VP8", mp4v: "MPEG-4", s263: "H.263", mp4a: "AAC", "ac-3": "AC-3", "ec-3": "E-AC-3",
    Opus: "Opus", fLaC: "FLAC", alac: "ALAC", ".mp3": "MP3",
  };
  const WEBM_CODECS = {
    V_VP8: "VP8", V_VP9: "VP9", V_AV1: "AV1", "V_MPEG4/ISO/AVC": "H.264", "V_MPEGH/ISO/HEVC": "HEVC",
    A_OPUS: "Opus", A_VORBIS: "Vorbis", A_AAC: "AAC", A_FLAC: "FLAC", A_MPEG_L3: "MP3", A_AC3: "AC-3", A_EAC3: "E-AC-3",
  };
  // The first box of an MP4 or MOV file is one of these.
  const MP4_FIRST = new Set(["ftyp", "styp", "moov", "moof", "free", "skip", "wide", "mdat", "pdin", "sidx", "uuid"]);

  const u16 = (b, i) => (b[i] << 8) | b[i + 1];
  const u32 = (b, i) => b[i] * 0x1000000 + ((b[i + 1] << 16) | (b[i + 2] << 8) | b[i + 3]);
  const u64 = (b, i) => u32(b, i) * 0x100000000 + u32(b, i + 4);
  const fourcc = (b, i) => String.fromCharCode(b[i], b[i + 1], b[i + 2], b[i + 3]);

  /** The boxes in b[from, to). A box that goes past `to` ends at `to`. */
  function boxes(b, from, to) {
    const out = [];
    let i = from;
    while (i + 8 <= to) {
      let size = u32(b, i);
      let head = 8;
      if (size === 1) {
        if (i + 16 > to) break;
        size = u64(b, i + 8);
        head = 16;
      } else if (size === 0) {
        size = to - i; // to the end of the parent
      }
      if (size < head) break;
      out.push({ type: fourcc(b, i + 4), start: i + head, end: Math.min(i + size, to) });
      i += size;
    }
    return out;
  }

  /** Length in seconds from an mvhd or mdhd box (0 when not known). */
  function seconds(b, box) {
    const v1 = b[box.start] === 1;
    const at = box.start + (v1 ? 20 : 12);
    if (at + (v1 ? 12 : 8) > box.end) return 0;
    const scale = u32(b, at);
    const duration = v1 ? u64(b, at + 4) : u32(b, at + 4);
    if (!scale || !duration || duration === 0xffffffff || (v1 && u32(b, at + 4) === 0xffffffff)) return 0;
    return duration / scale;
  }

  /** The time scale of an mvhd box (for mehd). */
  function scaleOf(b, box) {
    const at = box.start + (b[box.start] === 1 ? 20 : 12);
    return at + 4 <= box.end ? u32(b, at) : 0;
  }

  /** The length of a fragmented file from its segment index (sidx). */
  function sidxSeconds(b, start, end) {
    if (start + 12 > end) return 0;
    const v1 = b[start] === 1;
    const scale = u32(b, start + 8);
    let i = start + 12 + (v1 ? 16 : 8) + 2;
    if (i + 2 > end || !scale) return 0;
    const count = u16(b, i);
    i += 2;
    if (i + count * 12 > end) return 0; // only part of the index is here
    let sum = 0;
    for (let k = 0; k < count; k++, i += 12) sum += u32(b, i + 4);
    return sum / scale;
  }

  /** The kind ("vide", "soun"), codec, picture size and length of a track. */
  function track(b, start, end) {
    const t = { kind: "", codec: "", width: 0, height: 0, seconds: 0, encrypted: false };
    for (const box of boxes(b, start, end)) {
      if (box.type === "tkhd") {
        const at = box.start + (b[box.start] === 1 ? 88 : 76);
        if (at + 8 <= box.end) {
          t.width = Math.floor(u32(b, at) / 65536);
          t.height = Math.floor(u32(b, at + 4) / 65536);
        }
      } else if (box.type === "mdia") {
        for (const m of boxes(b, box.start, box.end)) {
          if (m.type === "mdhd") t.seconds = seconds(b, m);
          else if (m.type === "hdlr" && m.start + 12 <= m.end) t.kind = fourcc(b, m.start + 8);
          else if (m.type === "minf") {
            const stbl = boxes(b, m.start, m.end).find((x) => x.type === "stbl");
            const stsd = stbl && boxes(b, stbl.start, stbl.end).find((x) => x.type === "stsd");
            const entry = stsd && boxes(b, stsd.start + 8, stsd.end)[0];
            if (!entry) continue;
            t.codec = entry.type;
            // Common encryption (CENC): the codec is hidden behind encv/enca.
            if (entry.type === "encv" || entry.type === "enca") t.encrypted = true;
            // A picture entry has its own size, for a track header without one.
            if (t.kind === "vide" && !(t.width && t.height) && entry.start + 28 <= entry.end) {
              t.width = u16(b, entry.start + 24);
              t.height = u16(b, entry.start + 26);
            }
          }
        }
      }
    }
    return t;
  }

  /**
   * The details of an MP4 file. `first` is the start of the file. `read(offset)`
   * gives HEAD_BYTES (or fewer) from `offset`; it is used when the index (moov)
   * comes after the media data, or when a long first track hides the second.
   * `total` is the size of the file, when known.
   */
  async function mp4Details(first, read, total, requirePayload = false) {
    let win = { b: first, base: 0 };
    let reads = 0;
    const has = (offset, length) => offset >= win.base && offset + length <= win.base + win.b.length;
    /** Makes the window hold b[offset, offset + length), with a read when necessary. */
    const ensure = async (offset, length) => {
      if (has(offset, length)) return true;
      if (reads >= MAX_READS || (total && offset >= total)) return false;
      reads++;
      const b = await read(offset);
      if (!b || !b.length) return false;
      win = { b, base: offset };
      return has(offset, Math.min(length, b.length)) && b.length >= Math.min(length, 8);
    };
    /** The box header at `offset`: { type, at, size, head }. */
    const boxAt = async (offset) => {
      if (!(await ensure(offset, 8))) return null;
      let i = offset - win.base;
      let size = u32(win.b, i);
      const type = fourcc(win.b, i + 4);
      let head = 8;
      if (size === 1) {
        if (!(await ensure(offset, 16)) || !has(offset, 16)) return null;
        i = offset - win.base;
        size = u64(win.b, i + 8);
        head = 16;
      } else if (size === 0) {
        size = (total || Infinity) - offset; // the last box of the file
      }
      if (!(size >= head) || !/^[\x20-\x7e]{4}$/.test(type)) return null;
      return { type, at: offset, size, head };
    };
    /** The part of a box that the window holds, at least its first `want` bytes. */
    const bodyOf = async (box, want) => {
      if (!(await ensure(box.at, Math.min(box.size, want)))) return null;
      const start = box.at - win.base + box.head;
      return { b: win.b, start, end: Math.min(box.at + box.size, win.base + win.b.length) - win.base };
    };

    // The top-level boxes, as far as "moov" (it can come after the media data).
    let pos = 0;
    let moov = null;
    let payload = false;
    for (let n = 0; n < 32 && !moov; n++) {
      if (total && pos >= total) break;
      const box = await boxAt(pos);
      if (!box) break;
      // A part of a stream (HLS or DASH segment), not a whole file.
      if (n === 0 && (box.type === "styp" || box.type === "moof")) return { segment: true };
      if (n === 0 && !MP4_FIRST.has(box.type)) return null;
      if (requirePayload && (box.at + box.size > total || box.type === "pssh")) return null;
      if (box.type === "mdat" && box.size > box.head) payload = true;
      if (box.type === "moov") moov = box;
      pos += box.size;
    }
    if (!moov) return null;

    const tracks = [];
    let movieSeconds = 0;
    let movieScale = 0;
    let fragmentSeconds = 0;
    let fragmented = false;
    let encrypted = false;
    let child = moov.at + moov.head;
    const moovEnd = moov.at + moov.size;
    while (child + 8 <= moovEnd) {
      const box = await boxAt(child);
      if (!box) break;
      if (box.type === "mvhd") {
        const body = await bodyOf(box, 128);
        if (body) {
          movieSeconds = seconds(body.b, body);
          movieScale = scaleOf(body.b, body);
        }
      } else if (box.type === "trak") {
        // The headers come first in a track; its sample tables can be long.
        const body = await bodyOf(box, 4096);
        if (body) tracks.push(track(body.b, body.start, body.end));
      } else if (box.type === "mvex") {
        fragmented = true;
        const body = await bodyOf(box, 1024);
        const mehd = body && boxes(body.b, body.start, body.end).find((x) => x.type === "mehd");
        if (mehd && movieScale && mehd.start + 8 <= mehd.end) {
          const v1 = body.b[mehd.start] === 1;
          const duration = v1 ? u64(body.b, mehd.start + 4) : u32(body.b, mehd.start + 4);
          fragmentSeconds = duration / movieScale;
        }
      } else if (box.type === "pssh") {
        encrypted = true; // a DRM system's data
      }
      child = box.at + box.size;
    }
    const complete = child >= moovEnd;
    // A separate init segment also has a moov and a video track. Only
    // allow local saves when the same file contains actual media bytes.
    if (requirePayload) {
      if (child !== moovEnd || moovEnd > total) return null;
      for (let n = 0; !payload && pos < total && n < 16; n++) {
        const box = await boxAt(pos);
        if (!box || pos + box.size > total || box.type === "pssh") return null;
        payload = box.type === "mdat" && box.size > box.head;
        pos += box.size;
      }
      if (!payload) return null;
    }

    let length = movieSeconds || fragmentSeconds;
    // A fragmented file: the segment index after "moov" gives the length.
    if (!length && fragmented) {
      let at = moovEnd;
      for (let n = 0; n < 4; n++) {
        const box = await boxAt(at);
        if (!box || box.type === "moof" || box.type === "mdat") break;
        if (box.type === "sidx") {
          const body = await bodyOf(box, box.size);
          if (body) length = sidxSeconds(body.b, body.start, body.end);
          break;
        }
        at += box.size;
      }
    }
    const video = tracks.find((t) => t.kind === "vide");
    const audio = tracks.find((t) => t.kind === "soun");
    if (!length) length = (video && video.seconds) || (audio && audio.seconds) || 0;
    return {
      width: video ? video.width : 0,
      height: video ? video.height : 0,
      videoCodec: video ? MP4_CODECS[video.codec] || "" : "",
      audioCodec: audio ? MP4_CODECS[audio.codec] || "" : "",
      // null: not known (the index was too long to read to its end).
      hasVideo: video ? true : complete ? false : null,
      hasAudio: audio ? true : complete ? false : null,
      duration: length,
      encrypted: encrypted || tracks.some((t) => t.encrypted),
    };
  }

  // ---- WebM / Matroska (EBML) ----

  function ebmlId(b, i) {
    const first = b[i];
    let length = 1;
    let mask = 0x80;
    while (length <= 4 && !(first & mask)) {
      length++;
      mask >>= 1;
    }
    if (length > 4 || i + length > b.length) return null;
    let id = 0;
    for (let k = 0; k < length; k++) id = id * 256 + b[i + k];
    return { id, length };
  }

  function ebmlSize(b, i) {
    const first = b[i];
    let length = 1;
    let mask = 0x80;
    while (length <= 8 && !(first & mask)) {
      length++;
      mask >>= 1;
    }
    if (length > 8 || i + length > b.length) return null;
    let value = first & (mask - 1);
    let unknown = value === mask - 1;
    for (let k = 1; k < length; k++) {
      value = value * 256 + b[i + k];
      if (b[i + k] !== 0xff) unknown = false;
    }
    return { value, length, unknown };
  }

  const uint = (b, start, end) => {
    let v = 0;
    for (let i = start; i < end; i++) v = v * 256 + b[i];
    return v;
  };
  const float = (b, start, end) => {
    const view = new DataView(b.buffer, b.byteOffset + start, end - start);
    return end - start === 4 ? view.getFloat32(0) : end - start === 8 ? view.getFloat64(0) : 0;
  };
  const ascii = (b, start, end) => String.fromCharCode(...b.subarray(start, end)).replace(/\0+$/, "");

  const SEGMENT = 0x18538067;
  const CLUSTER = 0x1f43b675;
  const TRACK_ENTRY = 0xae;
  // Elements with the details inside: Segment, Info, Tracks, TrackEntry, Video, ContentEncodings, ContentEncoding.
  const MASTERS = new Set([SEGMENT, 0x1549a966, 0x1654ae6b, TRACK_ENTRY, 0xe0, 0x6d80, 0x6240]);

  /** The details of a WebM or Matroska file from its start. */
  function webmDetails(b, requirePayload = false) {
    let scale = 1000000; // nanoseconds for one unit of Duration
    let duration = 0;
    let encrypted = false;
    let complete = false;
    const tracks = [];
    let current = null;
    const walk = (from, to, depth = 0) => {
      if (depth > 16) return;
      let i = from;
      while (i < to) {
        const id = ebmlId(b, i);
        const size = id && ebmlSize(b, i + id.length);
        if (!size) return;
        const start = i + id.length + size.length;
        const end = size.unknown ? to : Math.min(start + size.value, to);
        if (id.id === CLUSTER) {
          complete = !requirePayload || end > start; // track details precede the first cluster
          return;
        }
        if (id.id === TRACK_ENTRY) {
          current = { type: 0, codec: "", width: 0, height: 0 };
          tracks.push(current);
        }
        if (MASTERS.has(id.id)) {
          walk(start, end, depth + 1);
          if (complete) return;
        } else if (id.id === 0x2ad7b1) scale = uint(b, start, end);
        else if (id.id === 0x4489) duration = float(b, start, end);
        else if (id.id === 0x83 && current) current.type = uint(b, start, end);
        else if (id.id === 0x86 && current) current.codec = ascii(b, start, end);
        else if (id.id === 0xb0 && current) current.width = uint(b, start, end);
        else if (id.id === 0xba && current) current.height = uint(b, start, end);
        else if (id.id === 0x5035) encrypted = true; // ContentEncryption
        if (size.unknown) return;
        i = start + size.value;
      }
    };
    walk(0, b.length);
    if (requirePayload && !complete) return null;
    const video = tracks.find((t) => t.type === 1);
    const audio = tracks.find((t) => t.type === 2);
    return {
      width: video ? video.width : 0,
      height: video ? video.height : 0,
      videoCodec: video ? WEBM_CODECS[video.codec] || "" : "",
      audioCodec: audio ? WEBM_CODECS[audio.codec] || "" : "",
      hasVideo: video ? true : complete ? false : null,
      hasAudio: audio ? true : complete ? false : null,
      duration: (duration * scale) / 1e9,
      encrypted,
    };
  }

  // Chromium's streaming WebM writer leaves out Duration. Patch only its
  // unindexed layout (unknown Segment size, leading Info) and reuse all
  // encoded chunks. Never shift existing indexes or rewrite a media frame.
  async function recordingDuration(file, milliseconds) {
    if (!(milliseconds > 0) || !Number.isFinite(milliseconds)) return file;
    const b = new Uint8Array(await file.slice(0, 4096).arrayBuffer());
    function element(at) {
      const id = ebmlId(b, at);
      if (!id) return;
      const size = ebmlSize(b, at + id.length);
      if (!size) return;
      const start = at + id.length + size.length;
      return { id: id.id, start, size, end: start + size.value };
    }
    const header = element(0);
    if (header?.id !== 0x1a45dfa3 || header.size.unknown) return file;
    const segment = element(header.end);
    if (segment?.id !== SEGMENT || !segment.size.unknown) return file;
    const info = element(segment.start);
    if (info?.id !== 0x1549a966 || info.size.length !== 1 || info.size.unknown || info.end > b.length) return file;
    let scale = 1000000;
    for (let i = info.start; i < info.end;) {
      const child = element(i);
      if (!child || child.size.unknown || child.end > info.end || child.id === 0x4489 || child.id === 0xbf) return file;
      if (child.id === 0x2ad7b1) scale = uint(b, child.start, child.end);
      i = child.end;
    }
    const duration = new Uint8Array(11);
    const size = info.size.value + duration.length;
    if (size >= 127 || !scale) return file;
    b[info.start - 1] = 0x80 | size;
    duration.set([0x44, 0x89, 0x88]);
    new DataView(duration.buffer).setFloat64(3, milliseconds * 1000000 / scale);
    return new Blob([b.subarray(0, info.end), duration, file.slice(info.end)], { type: file.type });
  }

  /** The details of a media file from its start (see mp4Details), or null for another format. */
  async function mediaHeadDetails(first, read, total, requirePayload = false) {
    if (!first || first.length < 8) return null;
    if (first[0] === 0x1a && first[1] === 0x45 && first[2] === 0xdf && first[3] === 0xa3) return webmDetails(first, requirePayload);
    if (MP4_FIRST.has(fourcc(first, 4))) return mp4Details(first, read, total, requirePayload);
    return null;
  }

  const exported = { HEAD_BYTES, mediaHeadDetails, mp4Details, webmDetails, recordingDuration };
  if (typeof module === "object" && module && module.exports) module.exports = exported;
  else globalThis.KlippoMediaHead = exported;
})();
