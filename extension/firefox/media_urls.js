// Shared by the content script and background worker. Use the same stream
// identity in both places, preserving the original signed query fields.
const HLS_MIMES = new Set(["application/vnd.apple.mpegurl", "application/x-mpegurl", "application/mpegurl", "audio/mpegurl", "audio/x-mpegurl"]);
const VERIFIED_VIDEO_TYPES = new Set(["video/mp4", "video/webm", "video/x-matroska", "video/x-msvideo",
  "video/x-flv", "video/mpeg", "video/mp2t", "video/vnd.dlna.mpeg-tts", "video/x-ms-wmv"]);
const SEGMENT_MIMES = new Set(["video/mp2t", "video/iso.segment", "audio/iso.segment"]);
const SEGMENT_EXTS = new Set(["ts", "m4s", "cmfv", "cmfa", "m4f"]);

function mediaAddress(value, base) {
  if (!value) return "";
  try {
    const url = new URL(value, base);
    if (!/^https?:$/.test(url.protocol) || url.username || url.password) return "";
    url.hash = "";
    return url.href;
  } catch {
    return "";
  }
}

// Keep the existing dedicated site handler in charge of these playback URLs.
function playerAddress(value, base) {
  const url = mediaAddress(value, base);
  return /^https?:\/\/(?:[^/]+\.)?googlevideo\.com(?::\d+)?\//i.test(url) ? "" : url;
}

function mediaMime(value) {
  return (value || "").split(";")[0].trim().toLowerCase();
}

function notMedia(mime) {
  return ["text/html", "application/xhtml+xml", "application/json", "text/vtt", "application/ttml+xml", "application/x-subrip"]
    .includes(mime) || mime.endsWith("+json");
}

function mediaPart(url, mime) {
  return SEGMENT_MIMES.has(mime) || SEGMENT_EXTS.has(extOf(url));
}

// Smooth Streaming shares the timed track picker and desktop handoff
// with DASH. Keep the actual format visible to the user.
function smoothAddress(url, mime) {
  return mime === "application/vnd.ms-sstr+xml" ||
    /\.(?:isml?\/manifest|ismc)(?:[?#]|$)/i.test(url.split("?")[0]);
}

// The network can identify manifests by response headers or API parameters.
// The page fallback requires an observed manifest or an explicit player source.
function manifestKind(url, mime, name = "", allowHints = false) {
  if (notMedia(mime)) return "";
  if (HLS_MIMES.has(mime)) return "hls";
  if (mime === "application/dash+xml" || mime === "video/vnd.mpeg.dash.mpd" || smoothAddress(url, mime)) return "dash";
  if (mediaPart(url, mime)) return "";
  const ext = extOf(url);
  if (["srt", "vtt", "ttml"].includes(ext)) return "";
  // A file can carry its parent playlist address as a query parameter.
  if (/^(audio|video)\//.test(mime) || mime === "application/mp4") allowHints = false;
  if (ext === "mpd" || /[.]mpd$/i.test(name) ||
      (allowHints && (/[.]mpd(?:[?&#]|$)/i.test(url) || /[?&](?:type|format|mime)=[^&]*(?:dash|mpd)/i.test(url)))) return "dash";
  if (mime === "application/xml" || mime === "text/xml") return "";
  // TeraBox, for example, uses a generic endpoint with type=M3U8_AUTO_720.
  if (ext === "m3u8" || ext === "m3u" || /[.]m3u8?$/i.test(name) ||
      (allowHints && (/m3u8/i.test(url) || hlsParameter(url)))) return "hls";
  return "";
}

function hlsParameter(url) {
  if (!/[?&](?:type|format|mime)=/i.test(url)) return false;
  try {
    for (const [field, value] of new URL(url).searchParams) {
      if (!/^(type|format|mime)$/i.test(field)) continue;
      if (/^(hls|m3u)$/i.test(value) || HLS_MIMES.has(mediaMime(value))) return true;
    }
  } catch {}
  return false;
}

// A generic .m3u may be a list of radio stations or local media. Treat it
// as HLS only after seeing HLS tags. Apply the same check to format hints.
function needsHlsCheck(url, mime, name = "") {
  return extOf(url) === "m3u" || /[.]m3u$/i.test(name) || (!HLS_MIMES.has(mime) && hlsParameter(url));
}

// Only an actual HLS or DASH document can establish a stream by its body.
function playlistSignature(text) {
  if (typeof text !== "string") return "";
  const start = text.slice(0, 2048).trimStart();
  if (/^#EXTM3U(?:\s|$)/.test(start) &&
      /^#EXT-X-(?:STREAM-INF|TARGETDURATION|MEDIA-SEQUENCE|PART-INF|ENDLIST|I-FRAME-STREAM-INF|IMAGE-STREAM-INF|I-FRAMES-ONLY|IMAGES-ONLY)\b/m.test(text)) return "hls";
  const xml = start.replace(/^<\?xml[^>]*>/i, "").replace(/<!--[\s\S]*?-->/g, "").trimStart();
  if (/^<(?:\w+:)?SmoothStreamingMedia\b/.test(xml) && /<(?:\w+:)?StreamIndex\b/.test(text)) return "dash";
  if (/^<(?:\w+:)?MPD(?:\s|>)/.test(xml) &&
      /<(?:\w+:)?(?:Period|AdaptationSet|Representation)(?:\s|\/?>)/.test(text)) return "dash";
  return "";
}

// Explicit video sources used in page metadata. Never treat player pages,
// inline documents, credentials, or individual transport segments as files.
function genericMediaPath(ext) {
  return !ext || /^(?:php|asp|aspx|ashx|cgi|jsp|do|svc|bin|dat|blob|raw|file|asset|media|data|srv)$/.test(ext);
}

function pageVideoKind(url, type) {
  const mime = mediaMime(type);
  if (notMedia(mime) || /^(?:image|audio)\//.test(mime) || mediaPart(url, mime)) return "";
  const stream = manifestKind(url, mime);
  if (stream) return stream;
  const ext = extOf(url);
  if (/^(mp4|m4v|webm|mkv|mov|flv|avi|wmv|3gp|ogv|mpg|mpeg)$/.test(ext)) return "file";
  if (genericMediaPath(ext) &&
      /^video\/(mp4|webm|ogg|quicktime|x-matroska)$/.test(mime)) return "file";
  return "";
}

function resourcePlaylistKind(url, mime) {
  // A direct file and a section of a stream may reference a parent
  // playlist in their query string. Neither is a playlist candidate.
  if (mediaPart(url, mime)) return "";
  return manifestKind(url, mime, "", pageVideoKind(url, "") !== "file");
}

function manifestMime(kind) {
  return kind === "dash" ? "application/dash+xml" : "application/vnd.apple.mpegurl";
}

function extOf(url) {
  try {
    const match = /\.([a-z0-9]{1,5})$/i.exec(new URL(url).pathname);
    return match ? match[1].toLowerCase() : "";
  } catch (e) {
    return "";
  }
}

/** Query names that pick a part of a file: Facebook's and Instagram's bytestart/byteend, "range=0-1048575". */
function isRangeParam(name, value) {
  return name === "bytestart" || name === "byteend" || (name === "range" && /^(bytes(=|%3d))?\d+-\d*$/i.test(value));
}

/** The query as written: [name (lower case), value, "name=value"] for each parameter. */
function rawParams(search) {
  return (search || "")
    .replace(/^\?/, "")
    .split("&")
    .filter(Boolean)
    .map((pair) => {
      const i = pair.indexOf("=");
      return [(i < 0 ? pair : pair.slice(0, i)).toLowerCase(), i < 0 ? "" : pair.slice(i + 1), pair];
    });
}

/** True when the address asks for a part of the file. */
function hasRangeParams(url) {
  try {
    return rawParams(new URL(url).search).some(([name, value]) => isRangeParam(name, value));
  } catch (e) {
    return false;
  }
}

/**
 * Same stream, other byte range: one entry, with the address of the whole file.
 * The other parameters stay as written: a signed address must not change.
 */
function mediaKey(url) {
  try {
    const u = new URL(url);
    u.hash = "";
    const google = u.hostname.endsWith(".googlevideo.com");
    const params = rawParams(u.search);
    // Low-latency HLS delivery directives identify one requested update.
    // Record from the full playlist, preserving every other byte of its query.
    const directive = (name, value) => /^_hls_(?:msn|part)$/.test(name) && /^\d+$/.test(value) ||
      name === "_hls_skip" && /^(?:yes|v2)$/i.test(value);
    const kept = params.filter(([name, value]) => !isRangeParam(name, value) &&
      !directive(name, value) && !(google && ["range", "rn", "rbuf"].includes(name)));
    if (kept.length !== params.length) u.search = kept.length ? "?" + kept.map((p) => p[2]).join("&") : "";
    return u.toString();
  } catch (e) {
    return url;
  }
}

// Display only plain, short text. Never put a signed URL in a heading,
// a filename suggestion, or an accessibility label.
const PAGE_VIDEO_LIMIT = 32;
function videoLabel(value, max = 120) {
  if (typeof value !== "string" || value.length > 512 || /(?:\w+:\/\/|[?&]\w+=|(?:data|blob):|[<>]|[a-z0-9_-]{40})/i.test(value)) return "";
  return value.replace(/[\x00-\x1f\x7f\u202a-\u202e\u2066-\u2069]+/g, " ").replace(/\s+/g, " ").trim().slice(0, max);
}

function videoInfo(source) {
  const title = videoLabel(source?.title);
  const height = typeof source?.height === "string" || typeof source?.height === "number" ? Number(source.height) : 0;
  const preview = source?.preview;
  return { ...(title && { title }), ...(Number.isInteger(height) && height >= 64 && height <= 16384 && { height }),
    ...(typeof preview === "string" && preview.length <= 12000 && /^data:image\/jpeg;base64,\/9j\/[a-zA-Z0-9+/]+=*$/.test(preview) && { preview }) };
}
