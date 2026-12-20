// Runs in YouTube's own page (MAIN world) because content scripts cannot see
// page variables. It answers content.js with the player's stream list and
// tells it when the page moves to another video or an ad starts or ends.
(() => {
  if (window.__klippoYoutube) return;
  window.__klippoYoutube = true;

  function pageVideoId() {
    const u = new URL(location.href);
    const shorts = /^\/(?:shorts|embed|live)\/([\w-]{11})/.exec(u.pathname);
    return u.searchParams.get("v") || (shorts && shorts[1]) || "";
  }

  function playerResponse() {
    for (const id of ["movie_player", "shorts-player"]) {
      const el = document.getElementById(id);
      try {
        const r = el && el.getPlayerResponse && el.getPlayerResponse();
        if (r && r.videoDetails) return r;
      } catch (e) {}
    }
    return window.ytInitialPlayerResponse || null;
  }

  function info() {
    const r = playerResponse();
    const want = pageVideoId();
    if (!r || !r.videoDetails || !r.streamingData) return null;
    if (want && r.videoDetails.videoId !== want) return null; // still the previous video
    // Paid films and other DRM videos: YouTube marks the stream with drmParams,
    // or each format carries a drmFamilies list (Widevine, PlayReady). Klippo
    // cannot download these.
    const adaptive = r.streamingData.adaptiveFormats || [];
    const drm = !!r.streamingData.drmParams || adaptive.some((f) => Array.isArray(f.drmFamilies) && f.drmFamilies.length);
    const formats = adaptive.map((f) => ({
      itag: f.itag,
      mime: f.mimeType || "",
      quality: f.qualityLabel || "",
      height: f.height || 0,
      fps: f.fps || 0,
      bitrate: f.bitrate || 0,
      averageBitrate: f.averageBitrate || 0,
      lmt: String(f.lastModified || "0"),
      xtags: f.xtags || "",
      size: f.contentLength ? Number(f.contentLength) : null,
      durationMs: f.approxDurationMs ? Number(f.approxDurationMs) : null,
      audioDefault: f.audioTrack ? !!f.audioTrack.audioIsDefault : true,
      // Videos with dubbed audio: one track for each language ("en.4", "English original").
      audioTrackId: f.audioTrack ? String(f.audioTrack.id || "") : "",
      audioTrackName: f.audioTrack ? String(f.audioTrack.displayName || "") : "",
    }));
    const isLive = !!r.videoDetails.isLive || r.microformat?.playerMicroformatRenderer?.liveBroadcastDetails?.isLiveNow === true;
    const lengthSeconds = Number(r.videoDetails.lengthSeconds) || 0;
    return {
      videoId: r.videoDetails.videoId,
      title: r.videoDetails.title || "",
      channel: r.videoDetails.author || "",
      playlist: playlistTitle(r.videoDetails.videoId),
      poster: r.videoDetails.thumbnail?.thumbnails?.at(-1)?.url || "",
      lengthSeconds,
      isLive,
      liveManifest: isLive && !drm ? r.streamingData.hlsManifestUrl || "" : "",
      chapters: isLive || drm ? [] : chapters(r, lengthSeconds),
      drm,
      formats,
      captions: captionTracks(r),
    };
  }

  function textOf(n) {
    if (!n) return "";
    if (n.simpleText) return String(n.simpleText);
    return Array.isArray(n.runs) ? n.runs.map((x) => x.text || "").join("") : "";
  }

  // A previous playlist can remain in the page after in-place navigation.
  // Only send a title when the playlist and current video both match.
  function playlistTitle(videoId) {
    const list = new URL(location.href).searchParams.get("list");
    if (!list) return "";
    let current;
    try { current = document.querySelector?.("ytd-watch-flexy")?.data; } catch {}
    for (const page of [current, window.ytInitialData]) {
      const panel = page?.contents?.twoColumnWatchNextResults?.playlist?.playlist;
      if (panel?.playlistId !== list) continue;
      const playing = page.currentVideoEndpoint?.watchEndpoint?.videoId
        || panel.contents?.[panel.currentIndex]?.playlistPanelVideoRenderer?.videoId;
      if (playing !== videoId) continue;
      const title = typeof panel.title === "string" ? panel.title : textOf(panel.title);
      if (title) return title.trim().slice(0, 160);
    }
    return "";
  }

  // Prefer the player bar's authored chapters, then automatic chapters.
  // On in-page navigation the previous video's overlays can still be present.
  function chapters(response, lengthSeconds) {
    const duration = Math.round(lengthSeconds * 1000);
    if (!Number.isSafeInteger(duration) || duration <= 0) return [];
    const details = response.videoDetails;
    const fromStarts = entries => {
      const list = [];
      for (const [time, label] of entries.slice(0, 501)) {
        const start_ms = Number(time);
        const title = String(label || "").trim().slice(0, 160);
        if (!title || !Number.isSafeInteger(start_ms) || start_ms < 0 || start_ms >= duration) continue;
        if (list.length && start_ms <= list.at(-1).start_ms) continue;
        if (list.length) list.at(-1).end_ms = start_ms;
        list.push({ title, start_ms, end_ms: duration });
      }
      return list.length > 1 ? list.slice(0, 500) : [];
    };
    const initial = window.ytInitialData;
    const initialId = initial?.currentVideoEndpoint?.watchEndpoint?.videoId || window.ytInitialPlayerResponse?.videoDetails?.videoId;
    for (const source of [response, initialId === details.videoId ? initial : null]) {
      const bar = source?.playerOverlays?.playerOverlayRenderer?.decoratedPlayerBarRenderer;
      const markers = (bar?.decoratedPlayerBarRenderer || bar)?.playerBar?.multiMarkersPlayerBarRenderer?.markersMap;
      if (!Array.isArray(markers)) continue;
      for (const key of ["DESCRIPTION_CHAPTERS", "AUTO_CHAPTERS"]) {
        const data = markers.find(m => m?.key === key)?.value?.chapters;
        if (!Array.isArray(data)) continue;
        const list = fromStarts(data.slice(0, 501).map(entry => {
          const c = entry?.chapterRenderer;
          return [c?.timeRangeStartMillis, textOf(c?.title)];
        }));
        if (list.length) return list;
      }
    }
    // Some players only provide the creator's timestamped description.
    const starts = [];
    for (const line of String(details.shortDescription || "").slice(0, 50000).split(/\r?\n/)) {
      const match = /^\s*(?:[-*•]\s*)?\[?(?:(\d{1,3}):)?(\d{1,3}):([0-5]\d)\]?\s*(?:[-–—:|]\s*|\s+)(.+)$/.exec(line);
      if (!match || (match[1] && +match[2] > 59)) continue;
      const seconds = +(match[1] || 0) * 3600 + +match[2] * 60 + +match[3];
      if (seconds === 0) starts.length = 0;
      starts.push([seconds * 1000, match[4]]);
    }
    return starts[0]?.[0] === 0 ? fromStarts(starts) : [];
  }

  /** The video's subtitles (written and automatic). */
  function captionTracks(r) {
    const list = (((r.captions || {}).playerCaptionsTracklistRenderer || {}).captionTracks) || [];
    const out = [];
    for (const c of list.slice(0, 100)) {
      try {
        if (!c || !c.baseUrl) continue;
        const url = new URL(c.baseUrl, location.origin);
        if (url.protocol !== "https:") continue;
        out.push({ url: url.href, lang: String(c.languageCode || ""), name: textOf(c.name), auto: c.kind === "asr" });
      } catch (e) {}
    }
    return out;
  }

  function adShowing() {
    const el = document.getElementById("movie_player");
    return !!(el && el.classList.contains("ad-showing"));
  }

  function post(data) {
    window.postMessage({ klippo: "youtube", ...data }, location.origin);
  }

  window.addEventListener("message", (e) => {
    if (e.source === window && e.data && e.data.klippo === "youtube-request") {
      post({ kind: "info", info: info(), ad: adShowing() });
    }
  });
  document.addEventListener("yt-navigate-finish", () => post({ kind: "changed" }));

  // Ads play through the same player; content.js tells the background so it
  // keeps the stream session of the real video.
  let lastAd = null;
  setInterval(() => {
    const ad = adShowing();
    if (ad !== lastAd) {
      lastAd = ad;
      post({ kind: "ad", ad });
    }
  }, 1000);
  // content.js can start first: tell it that questions now get an answer.
  post({ kind: "changed" });
})();
