// Shared by the content script and background worker. Use the same stream
// identity in both places, preserving the original signed query fields.
const HLS_MIMES = new Set(["application/vnd.apple.mpegurl", "application/x-mpegurl", "application/mpegurl", "audio/mpegurl", "audio/x-mpegurl"]);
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

// The network can identify manifests by response headers or API parameters.
// The page fallback requires an observed manifest or an explicit player source.
function manifestKind(url, mime, name = "", allowHints = false) {
  if (notMedia(mime)) return "";
  if (HLS_MIMES.has(mime)) return "hls";
  if (mime === "application/dash+xml" || mime === "video/vnd.mpeg.dash.mpd") return "dash";
  if (mediaPart(url, mime)) return "";
  const ext = extOf(url);
  if (["srt", "vtt", "ttml"].includes(ext)) return "";
  // A file can carry its parent playlist address as a query parameter.
  if (/^(audio|video)\//.test(mime) || mime === "application/mp4") allowHints = false;
  if (ext === "mpd" || /[.]mpd$/i.test(name) ||
      (allowHints && (/[.]mpd(?:[?&#]|$)/i.test(url) || /[?&](?:type|format|mime)=[^&]*(?:dash|mpd)/i.test(url)))) return "dash";
  if (mime === "application/xml" || mime === "text/xml") return "";
  // TeraBox, for example, uses a generic endpoint with type=M3U8_AUTO_720.
  if (ext === "m3u8" || /[.]m3u8$/i.test(name) || (allowHints && /m3u8/i.test(url))) return "hls";
  return "";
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
    const kept = params.filter(([name, value]) => !isRangeParam(name, value) && !(google && ["range", "rn", "rbuf"].includes(name)));
    if (kept.length !== params.length) u.search = kept.length ? "?" + kept.map((p) => p[2]).join("&") : "";
    return u.toString();
  } catch (e) {
    return url;
  }
}
