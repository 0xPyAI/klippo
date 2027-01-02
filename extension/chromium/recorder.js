// Everything here lives in a visible extension tab. Only the user's click
// can open a picker. No page messages, automatic sharing or microphone.
(() => {
  "use strict";
  const api = globalThis.browser ?? globalThis.chrome;
  const $ = id => document.getElementById(id);
  const preview = $("preview");
  const recording = globalThis.KlippoRecording;
  const destination = recording.destination();
  const tabParam = Number(new URLSearchParams(location.search || "").get("tab"));
  // The tab the popup was opened on. Capture assist is applied only while
  // this tab is shared, and only to protected videos in that tab.
  let assistTab = Number.isSafeInteger(tabParam) && tabParam > 0 ? tabParam : null;
  let assistOn = false;
  function assist(on) {
    on = !!on;
    if (assistTab === null || assistOn === on) return;
    assistOn = on;
    try {
      Promise.resolve(api.runtime.sendMessage({ type: "klippo-drm-assist", tabId: assistTab, on })).catch(() => {});
    } catch {}
  }
  api.runtime.onMessage?.addListener?.(msg => {
    if (msg?.type === "klippo-recorder-target" && Number.isSafeInteger(msg.tabId) && msg.tabId > 0 && !active) {
      assistTab = msg.tabId;
    }
  });

  function diskHint() {
    $("diskHint").textContent = !destination ? "Memory recording stops at about 512 MiB. Disk mode is unavailable here." :
      !$("disk").checked ? "Memory recording stops at about 512 MiB. Choose disk for longer sessions." :
      destination === "direct" ? "Choose a WebM file at Start. The file is finalized when you stop." :
      "Uses temporary extension storage until you save. Leave enough disk space for both copies.";
  }
  const idle = "Choose a browser tab and enable tab audio in the sharing window. Klippo never uses your microphone.";
  const noAudio = "No tab audio was shared. Choose the tab again and enable audio in the sharing window, or clear Include tab audio for a silent recording.";
  const labels = {
    idle: "Ready", choosing: "Choosing a tab", ready: "Preview", opening: "Preparing file", recording: "Recording",
    paused: "Paused", stopping: "Finishing", saving: "Saving", retry: "Unsaved", saved: "Saved", unavailable: "Unavailable",
  };
  let state = "idle", active = null;

  function show(next, message, error = false) {
    state = next;
    document.body.dataset.state = state;
    document.title = labels[state] + " · Klippo tab recorder";
    $("status").textContent = labels[state];
    const start = ["idle", "choosing", "saved"].includes(state);
    const running = ["recording", "paused"].includes(state);
    $("audioOption").hidden = $("choose").hidden = !start;
    $("audio").disabled = $("choose").disabled = state === "choosing";
    $("choose").textContent = state === "saved" ? "Record another tab" : "Choose a tab";
    const setup = start || state === "ready";
    $("diskOption").hidden = !destination || !setup;
    $("diskHint").hidden = !setup;
    $("disk").disabled = state === "choosing";
    diskHint();
    $("start").hidden = state !== "ready";
    $("pause").hidden = $("stop").hidden = !running;
    $("pause").textContent = state === "paused" ? "Resume" : "Pause";
    $("save").hidden = state !== "retry";
    $("discard").hidden = !(running || state === "ready" || state === "retry");
    $("discard").textContent = state === "ready" ? "Stop sharing" : "Discard";
    $("message").className = error ? "error" : "";
    $("message").textContent = message;
    const live = state === "ready" || state === "opening" || running;
    $("placeholder").hidden = live;
    preview.hidden = !live;
    $("emptyTitle").textContent = state === "saved" ? "Recording saved" :
      state === "retry" ? "Your recording is still here" :
      state === "saving" || state === "stopping" ? "Saving your recording" :
      state === "unavailable" ? "Tab recording is unavailable" : "Preview your tab here";
    $("emptyHint").textContent = state === "saved" ? "Your WebM file is in the location you chose." :
      state === "unavailable" ? "Try a browser with tab sharing and WebM recording." :
      ["retry", "saving", "stopping"].includes(state) ? "Keep this tab open until the file is saved." :
      "You decide when recording starts.";
  }

  function tick(s) {
    const ms = s.elapsed + (s.since == null ? 0 : performance.now() - s.since);
    const seconds = Math.floor(ms / 1000);
    $("time").textContent = [Math.floor(seconds / 3600), Math.floor(seconds / 60) % 60, seconds % 60]
      .map(v => String(v).padStart(2, "0")).join(":");
    $("size").textContent = s.bytes ? (s.bytes / 1048576).toFixed(1) + " MB" : "0 MB";
  }

  function freeze(s) {
    if (s.since != null) s.elapsed += performance.now() - s.since;
    s.since = null;
    clearInterval(s.timer);
    tick(s);
  }

  function release(s) {
    for (const track of s.stream?.getTracks() || []) track.stop();
    s.stream = null;
    preview.srcObject = null;
    clearInterval(s.timer);
    if (s.url) URL.revokeObjectURL(s.url);
    s.url = null;
    assist(false);
  }

  function discard(message, error = false) {
    const s = active;
    if (!s) return;
    active = null;
    if (s.encoder && s.encoder.state !== "inactive") {
      try { s.encoder.stop(); } catch {}
    }
    release(s);
    s.parts.length = 0;
    s.file = null;
    s.disk?.dispose();
    tick({ elapsed: 0, bytes: 0 });
    $("sound").textContent = "No tab shared";
    show("idle", message, error);
  }

  function finishDownload(id, status) {
    const s = active;
    if (!s || state !== "saving" || !Number.isInteger(id) || id !== s.downloadId) return;
    if (status === "complete") {
      release(s);
      active = null;
      s.disk?.dispose();
      show("saved", s.reason || "Your recording was saved on this device.");
    } else if (status === "interrupted") {
      release(s);
      show("retry", "The save was interrupted. Choose Save again to keep the recording.", true);
    }
  }

  async function save(s) {
    if (s !== active || !s?.file) return;
    s.downloadId = null;
    show("saving", "Choose a location for your WebM file. Keep this tab open until the download finishes.");
    try {
      s.url = URL.createObjectURL(s.file);
      const id = await api.downloads.download({ url: s.url, filename: s.name, saveAs: true, conflictAction: "uniquify" });
      if (s !== active) return;
      if (!Number.isInteger(id)) throw Error();
      s.downloadId = id;
      // A small file can finish before download() returns the new id.
      const [item] = await api.downloads.search({ id }).catch(() => []);
      finishDownload(id, item?.state);
    } catch {
      if (s !== active) return;
      release(s);
      show("retry", "The recording hasn't been saved. Choose Save again or discard it.", true);
    }
  }

  async function finished(s) {
    if (s !== active || s.file || s.finishing) return;
    s.finishing = true;
    show("saving", "Finishing your recording. Keep this tab open.");
    freeze(s);
    release(s);
    if (!s.bytes) return discard("No video frames were recorded. Check playback and try again.", true);
    if (s.disk) {
      try {
        s.file = await s.disk.finish(s.elapsed);
        if (s !== active) return;
        if (s.file) return save(s);
        active = null;
        s.disk.dispose();
        show("saved", s.reason || "Your WebM file was saved directly to disk.");
      } catch {
        if (s === active) discard("Disk recording failed. The file was not saved. Check available space and write access.", true);
      }
      return;
    }
    s.file = new Blob(s.parts, { type: "video/webm" });
    s.parts.length = 0;
    s.encoder = null;
    // A failed optional metadata update must not lose a valid recording.
    try { s.file = await globalThis.KlippoMediaHead.recordingDuration(s.file, s.elapsed); }
    catch {}
    if (active === s) save(s);
  }

  function stop(s, reason = "") {
    if (!s || s !== active) return;
    if (state === "ready" || state === "opening") return discard(reason || "Sharing stopped before recording began.");
    if (!["recording", "paused"].includes(state)) return;
    s.reason = reason;
    show("stopping", reason || "Finishing the last part of the video…");
    freeze(s);
    if (s.encoder.state !== "inactive") {
      try { s.encoder.stop(); } catch { return finished(s); }
    }
    // MediaRecorder sends the last dataavailable before its stop event.
    release(s);
  }

  function valid(s) {
    const track = s.stream?.getVideoTracks()[0];
    if (!track || track.readyState !== "live" || track.getSettings?.().displaySurface !== "browser") {
      return "Select a browser tab. Klippo does not record windows or entire screens.";
    }
    if (s.audio && !s.stream.getAudioTracks().some(t => t.readyState === "live")) return noAudio;
    return "";
  }

  async function choose() {
    if (active || !["idle", "saved"].includes(state)) return;
    const s = { parts: [], bytes: 0, elapsed: 0, audio: $("audio").checked };
    active = s;
    tick(s);
    $("sound").textContent = "No tab shared";
    show("choosing", "Choose a browser tab in the sharing window.");
    try {
      const stream = await navigator.mediaDevices.getDisplayMedia({
        video: { displaySurface: "browser", frameRate: { ideal: 30, max: 30 } },
        audio: s.audio, selfBrowserSurface: "exclude", monitorTypeSurfaces: "exclude",
        surfaceSwitching: "exclude", systemAudio: "exclude",
      });
      if (s !== active) {
        for (const track of stream.getTracks()) track.stop();
        return;
      }
      s.stream = stream;
      if (!s.audio) {
        for (const track of stream.getAudioTracks()) {
          track.stop();
          stream.removeTrack(track);
        }
      }
      const error = valid(s);
      if (error) return discard(error, true);
      for (const track of stream.getTracks()) {
        track.addEventListener("ended", () => stop(s, track.kind === "audio" ?
          "Tab audio ended. Recording stopped." : "Tab sharing ended. Recording stopped."), { once: true });
      }
      preview.muted = true;
      preview.srcObject = stream;
      assist(true);
      $("sound").textContent = s.audio ? "Tab audio on" : "Video only";
      show("ready", "Check the preview, then start recording. Everything visible in the shared tab will be recorded.");
    } catch (err) {
      if (active !== s) return;
      if (err?.name === "NotAllowedError" || err?.name === "AbortError") {
        discard("No tab was shared. Choose a tab when you're ready.");
      } else {
        discard("Could not share this tab. Check your browser's tab sharing settings and try again.", true);
      }
    }
  }

  async function start() {
    const s = active;
    if (!s || state !== "ready") return;
    const error = valid(s);
    if (error) return discard(error, true);
    try {
      const mimeType = recording.mime(s.audio);
      if (!mimeType) throw Error();
      s.name = recording.name();
      if (destination && $("disk").checked) {
        show("opening", "Preparing the recording file…");
        try {
          const disk = await recording.open(s.name, () => stop(s, "Disk writing failed."));
          if (active !== s) return disk.dispose();
          s.disk = disk;
        } catch (err) {
          if (s !== active) return;
          const canceled = err?.name === "AbortError";
          show("ready", canceled ? "No file was chosen. Recording has not started." :
            "Could not open the recording file. Check disk access or turn off disk mode.", !canceled);
          return;
        }
        const problem = valid(s);
        if (problem) return discard(problem, true);
      }
      const encoder = s.encoder = new MediaRecorder(s.stream, { mimeType });
      encoder.ondataavailable = event => {
        if (active !== s || !event.data?.size || s.file) return;
        s.bytes += event.data.size;
        tick(s);
        if (s.disk) {
          if (!s.disk.append(event.data)) stop(s, "The drive fell behind. Recording stopped to finish pending writes.");
        } else {
          s.parts.push(event.data);
          if (s.bytes >= recording.memoryLimit) stop(s, "Recording stopped at the 512 MiB memory limit.");
        }
      };
      encoder.onstop = () => finished(s);
      encoder.onerror = () => stop(s, "The encoder stopped early. Check the saved portion before closing.");
      encoder.start(1000);
      s.since = performance.now();
      s.timer = setInterval(() => {
        const problem = valid(s);
        if (problem) stop(s, "Sharing changed. Recording stopped.");
        else tick(s);
      }, 500);
      show("recording", s.disk ? "Writing to disk. Stop and save before closing this tab." : "Recording the selected tab. Stop and save when you're done.");
    } catch {
      discard("Could not start the WebM recorder. Try sharing a different tab or restarting your browser.", true);
    }
  }

  function pause() {
    const s = active;
    if (!s || !["paused", "recording"].includes(state)) return;
    try {
      if (state === "recording") {
        s.encoder.pause();
        s.elapsed += performance.now() - s.since;
        s.since = null;
        show("paused", "Recording is paused. The preview is still live.");
      } else {
        if (valid(s)) return stop(s, "Sharing ended while paused.");
        s.encoder.resume();
        s.since = performance.now();
        show("recording", s.disk ? "Writing to disk. Stop and save before closing this tab." : "Recording the selected tab. Stop and save when you're done.");
      }
    } catch { stop(s, "The recorder stopped unexpectedly. Check the saved portion."); }
  }

  $("choose").addEventListener("click", choose);
  $("start").addEventListener("click", start);
  $("pause").addEventListener("click", pause);
  $("stop").addEventListener("click", () => stop(active));
  $("save").addEventListener("click", () => { if (state === "retry") save(active); });
  $("disk").addEventListener("change", diskHint);
  $("audio").addEventListener("change", () => {
    if (!active) show("idle", $("audio").checked ? idle : "Your recording will be silent. Choose the tab you want to record.");
  });
  $("discard").addEventListener("click", () => {
    if (state === "ready") discard("Sharing stopped. Nothing was recorded.");
    else if (["recording", "paused", "retry"].includes(state) && window.confirm("Discard this recording? The unsaved video will be lost.")) {
      discard("Recording discarded.");
    }
  });
  window.addEventListener("beforeunload", e => {
    if (["recording", "paused", "stopping", "saving", "retry"].includes(state)) {
      e.preventDefault();
      e.returnValue = true;
    }
  });
  window.addEventListener("pagehide", () => discard(idle));
  if (!navigator.mediaDevices?.getDisplayMedia || typeof MediaRecorder === "undefined" ||
      !MediaRecorder.isTypeSupported?.("video/webm") || !api?.downloads?.download) {
    show("unavailable", "This browser cannot record a shared tab as WebM. Try Brave, Chrome or Edge with tab sharing enabled.", true);
  } else {
    api.downloads.onChanged.addListener(delta => finishDownload(delta.id, delta.state?.current));
    api.downloads.onErased?.addListener(id => finishDownload(id, "interrupted"));
    show("idle", idle);
  }
})();
