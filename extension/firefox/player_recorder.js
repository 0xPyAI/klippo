// Runs only in the extension's isolated world. A real click in the closed
// panel opens these controls. A second real click starts the selected player.
// Protected (DRM) playback cannot use captureStream(), so Klippo records the
// tab, crops it to the player and uses the temporary DRM capture assist.
function createPlayerRecorder({ el, style, permitted, workerPlayer, onChange, isProtected, assist }) {
  const output = globalThis.KlippoRecording;
  let current, supported, silent;
  const protects = video => !!(isProtected && isProtected(video));

  // A player can attach its MediaSource directly to srcObject. Device and call
  // streams are still excluded; only worker handles and MediaSource qualify.
  function sourceObject(video) {
    if (!video?.srcObject) return false;
    if (workerPlayer(video)) return true;
    return typeof MediaSource !== "undefined" && video.srcObject instanceof MediaSource;
  }

  function available(video) {
    if (!video?.isConnected || typeof (video.captureStream || video.mozCaptureStream) !== "function") return false;
    if (video.tagName === "CANVAS") {
      silent ??= !!output.mime(false);
      return silent && video.width > 0 && video.height > 0 && permitted(video);
    }
    if (video.tagName !== "VIDEO" || video.readyState < 1 ||
        (video.srcObject ? !sourceObject(video) : !/^(?:https?:|blob:|data:video\/)/i.test(video.currentSrc))) return false;
    supported ??= !!output.mime(true);
    return supported && permitted(video);
  }

  function open(video, event) {
    if (!event?.isTrusted || current || !available(video)) return;
    const canvas = video.tagName === "CANVAS";
    const drm = !canvas && protects(video);
    const source = video.srcObject || video.currentSrc;
    const readyTitle = canvas ? "Record this canvas" : "Record this player";
    const host = el("klippo-player-recorder");
    const panel = host.attachShadow({ mode: "closed" });
    style(panel);
    for (const [key, val] of Object.entries({
      all: "initial", position: "fixed", "z-index": "2147483647", right: "12px", bottom: "12px",
    })) host.style.setProperty(key, val, "important");
    const box = el("div", "wrap capture");
    box.setAttribute("role", "dialog");
    box.setAttribute("aria-label", "Klippo player recording");
    const title = el("strong", "", readyTitle);
    const time = el("span", "clock");
    const header = el("div", "capture-head");
    header.append(title, time);
    const message = el("div", "capture-info");
    message.setAttribute("role", "status");
    const actions = el("div", "capture-actions");
    const opts = el("div", "capture-options");
    function option(label, checked) {
      const row = el("label", "");
      const input = el("input", "");
      input.type = "checkbox";
      input.checked = checked;
      row.append(input, el("span", "", label));
      opts.append(row);
      return input;
    }
    // A canvas has no associated audio. Never mix in another player or
    // request device audio in an attempt to supply a soundtrack. Protected
    // players are captured from the tab, so their sound is the tab audio.
    const sound = !canvas && option(drm ? "Include tab audio" : "Include player audio", true);
    const disk = output.destination() === "direct" && option("Write to disk while recording", false);
    const primary = el("button", "primary");
    const pause = el("button", "");
    const dismiss = el("button", "dismiss");
    actions.append(dismiss, pause, primary);
    box.append(header, message, opts, actions);
    panel.append(box);

    let state, session;
    const running = () => state === "recording" || state === "paused";
    const selected = () => (video.srcObject || video.currentSrc) === source && available(video);
    const live = () => current === host;
    const valid = s => live() && session === s;
    function render(next, text) {
      state = next;
      box.setAttribute("data-state", state);
      const setup = state === "ready", saved = state === "saved", retry = state === "retry";
      title.textContent = setup ? readyTitle : state === "recording" ? (canvas ? "Recording canvas" : "Recording player") :
        state === "paused" ? "Recording paused" : state === "opening" ? "Choose a file" :
        retry ? "Your WebM is ready" : saved ? "Recording saved" : state === "error" ? "Recording stopped" : "Finishing…";
      message.textContent = text;
      opts.hidden = !setup;
      pause.hidden = !running();
      pause.textContent = state === "paused" ? "Resume" : "Pause";
      primary.hidden = !(running() || setup || retry);
      primary.textContent = setup ? "Start recording" : retry ? "Save again" : "Stop and save";
      dismiss.textContent = running() ? "Discard" : setup || state === "opening" ? "Cancel" : "Close";
      dismiss.hidden = state === "stopping";
    }

    function help() {
      const intro = canvas ? "Canvas video only. For sound, use Record a tab. " :
        !canvas && protects(video) ?
          "Protected playback is captured from this tab and cropped to the player. Keep this tab in front and share this tab when asked. " :
          "Only this video is recorded. ";
      return intro + (disk?.checked ?
        "Pick a WebM file at Start and stop before leaving this page." :
        "Memory mode stops at about 512 MiB." + (disk ? "" : " For longer sessions, use Record a tab with disk mode."));
    }

    function attach() {
      const fs = document.fullscreenElement;
      const parent = fs && fs.tagName !== "VIDEO" ? fs : document.documentElement;
      if (host.parentNode !== parent) parent.append(host);
    }

    function release(s) {
      clearInterval(s.timer);
      for (const track of s.stream?.getTracks() || []) track.stop();
      s.stream = null;
      if (s.assist) {
        s.assist = false;
        try { assist?.stop?.(video); } catch {}
      }
    }

    function cleanup() {
      const s = session;
      session = null;
      if (!s) return;
      try { if (s.rec && s.rec.state !== "inactive") s.rec.stop(); } catch {}
      release(s);
      s.disk?.dispose();
      s.parts.length = 0;
      if (s.url) setTimeout(() => URL.revokeObjectURL(s.url), 30000);
    }

    function close() {
      if (!live()) return;
      cleanup();
      current = null;
      for (const [target, name, fn] of listeners) target.removeEventListener(name, fn, true);
      host.remove();
      onChange();
    }

    function elapsed(s) {
      return s.elapsed + (s.since == null ? 0 : performance.now() - s.since);
    }

    function tick(s) {
      const seconds = Math.floor(elapsed(s) / 1000);
      time.textContent = [Math.floor(seconds / 3600), Math.floor(seconds / 60) % 60, seconds % 60]
        .map(n => String(n).padStart(2, "0")).join(":") + " · " + (s.bytes / 1048576).toFixed(1) + " MiB";
    }

    function save(s) {
      const link = el("a", "");
      link.href = s.url;
      link.download = s.name;
      link.hidden = true;
      panel.append(link);
      try { link.click(); }
      finally { link.remove(); }
    }

    async function finish(s) {
      if (!valid(s) || s.finishing) return;
      s.finishing = true;
      s.elapsed = elapsed(s);
      s.since = null;
      release(s);
      tick(s);
      render("stopping", "Finishing the WebM file. Keep this page open.");
      if (!s.bytes) {
        cleanup();
        return render("error", "No frames were recorded. Play the video and try again.");
      }
      try {
        if (s.disk) {
          await s.disk.finish(s.elapsed);
          if (!valid(s)) return;
          cleanup();
          return render("saved", s.reason || "The WebM file was saved to disk.");
        }
        let file = new Blob(s.parts, { type: "video/webm" });
        s.parts.length = 0;
        try { file = await globalThis.KlippoMediaHead.recordingDuration(file, s.elapsed); } catch {}
        if (!valid(s)) return;
        s.url = URL.createObjectURL(file);
        render("retry", (s.reason ? s.reason + " " : "") + "Check browser downloads before closing. You can save this file again.");
        save(s);
      } catch {
        if (!valid(s)) return;
        if (s.url) return render("retry", "The browser did not save the file. Choose Save again.");
        cleanup();
        render("error", "The recording could not be saved. Check free space and file permissions.");
      }
    }

    function stop(reason = "") {
      const s = session;
      if (!s || !running()) return;
      s.reason = reason;
      s.elapsed = elapsed(s);
      s.since = null;
      render("stopping", "Saving the last frames…");
      clearInterval(s.timer);
      if (s.rec.state !== "inactive") {
        try { s.rec.stop(); } catch { finish(s); }
      }
    }

    function pauseOrResume() {
      const s = session;
      if (!s || !running()) return;
      try {
        if (state === "paused") {
          if (!selected()) return stop("The player changed.");
          if (video.paused) return render("paused", "Play the video, then choose Resume.");
          s.rec.resume();
          s.since = performance.now();
          render("recording", s.description);
        } else {
          s.rec.pause();
          s.elapsed = elapsed(s);
          s.since = null;
          render("paused", "Resume to keep recording this player.");
        }
      } catch { stop("The player stopped unexpectedly."); }
    }

    function changed() {
      if (!live()) return;
      if (running()) stop("The selected video ended or changed.");
      else if (state === "opening" || state === "ready") close();
    }

    function protectedVideo() {
      if (!live() || !running() && state !== "opening" && state !== "ready") return;
      cleanup();
      render("error", "Protected playback cannot be recorded.");
    }

    function check(s) {
      if (!valid(s) || !running()) return;
      // Tab capture keeps working when protected playback starts. Element
      // capture of a normal player cannot continue after EME protects it.
      if ((!s.tab && protects(video)) || !permitted(video)) return protectedVideo();
      if (s.assist) {
        try { assist?.refresh?.(video); } catch {}
      }
      if (!selected() || !host.isConnected || video.ended) return changed();
      if (s.stream.getTracks().some(t => t.readyState !== "live" || !video.paused && t.muted)) {
        return stop("A required track is no longer available.");
      }
      tick(s);
    }

    // Protected playback needs the tab surface. Ask for the current tab,
    // crop the track to this player and switch on the capture assist.
    async function captureProtectedTab(s, cropTarget) {
      const stopAll = stream => { for (const track of stream.getTracks()) track.stop(); };
      let display;
      try {
        display = await navigator.mediaDevices.getDisplayMedia({
          video: { displaySurface: "browser", frameRate: { ideal: 30, max: 30 } },
          audio: s.sound, preferCurrentTab: true, selfBrowserSurface: "exclude",
          monitorTypeSurfaces: "exclude", surfaceSwitching: "exclude", systemAudio: "exclude",
        });
      } catch (error) {
        if (error?.name === "AbortError") {
          throw userError("No tab was shared. Choose Start recording to try again.");
        }
        if (error?.name === "NotAllowedError") {
          throw userError(window.top !== window ? "This embedded player cannot capture the tab. Use Record a tab." :
            "No tab was shared. Choose Start recording to try again.");
        }
        throw userError("This browser cannot capture this tab from the player. Use Record a tab.");
      }
      if (!valid(s)) { stopAll(display); return null; }
      const track = display.getVideoTracks()[0];
      if (!track || track.readyState !== "live" || track.getSettings?.().displaySurface !== "browser") {
        stopAll(display);
        throw userError("Choose this tab in the sharing window. Klippo does not record windows or screens.");
      }
      if (!s.sound) {
        for (const audio of display.getAudioTracks()) {
          audio.stop();
          display.removeTrack(audio);
        }
      }
      try {
        await track.cropTo(cropTarget);
      } catch {
        stopAll(display);
        throw userError("Share this tab, not another tab, window or screen, to record protected playback. Or use Record a tab.");
      }
      if (!valid(s)) { stopAll(display); return null; }
      return display;
    }

    function userError(message) {
      const error = Error(message);
      error.userMessage = message;
      return error;
    }

    async function start() {
      if (state !== "ready" || !selected()) return close();
      if (!canvas && (video.paused || video.ended || video.readyState < 2)) {
        return render("ready", "Play the video first, then choose Start recording.");
      }
      const drm = !canvas && protects(video);
      const s = session = { parts: [], elapsed: 0, bytes: 0, name: output.name(), sound: !canvas && sound.checked, tab: drm };
      render("opening", drm ? "Choose this tab in the sharing window to record protected playback…" : "Preparing your recording…");
      let problem = "This browser cannot capture this player. Try Record a tab.";
      try {
        let cropTarget;
        if (drm) {
          problem = "This browser cannot capture protected playback from the player. Use Record a tab.";
          if (typeof navigator === "undefined" || typeof navigator.mediaDevices?.getDisplayMedia !== "function" ||
              typeof CropTarget === "undefined" || typeof CropTarget.fromElement !== "function") throw Error();
          // Ask for the crop target while the click's user activation is fresh.
          problem = "This browser cannot crop protected playback to this player. Use Record a tab.";
          try { cropTarget = await CropTarget.fromElement(video); } catch { throw Error(); }
          problem = "No tab was shared. Choose Start recording to try again.";
          const display = await captureProtectedTab(s, cropTarget);
          if (!display || !valid(s)) return;
          s.stream = display;
          problem = "This browser could not start recording. Try Record a tab.";
          if (assist?.start) {
            assist.start(video);
            s.assist = true;
          }
          if (disk?.checked) {
            try {
              const sink = await output.open(s.name, () => { if (valid(s)) stop("Disk writing failed."); });
              if (!valid(s)) return sink.dispose();
              s.disk = sink;
            } catch (err) {
              if (!valid(s)) return;
              cleanup();
              const canceled = err?.name === "AbortError";
              return render("ready", canceled ? "No file was chosen. Recording has not started." :
                "Could not open the recording file. Check disk access or turn off disk mode.");
            }
          }
        } else {
          if (disk?.checked) {
            problem = "Could not open a file. Check write access or turn off disk mode.";
            const sink = await output.open(s.name, () => { if (valid(s)) stop("Disk writing failed."); });
            if (!valid(s)) return sink.dispose();
            s.disk = sink;
          }
          if (!selected() || video.paused || video.ended) return close();
          problem = canvas ? "This canvas does not allow capture. Check that its content can be recorded." :
            "This player does not allow video capture. Try Record a tab.";
          const capture = video.captureStream || video.mozCaptureStream;
          s.stream = canvas ? capture.call(video, 30) : capture.call(video);
        }
        const usable = t => t.readyState === "live" && !t.muted;
        if (!s.stream.getVideoTracks().some(usable)) throw Error();
        if (s.sound) {
          problem = drm ? "No tab audio was shared. Clear Include tab audio to make a silent recording." :
            "No player audio is available. Clear Include player audio to make a silent recording.";
          if (!s.stream.getAudioTracks().some(usable)) throw Error();
        } else {
          for (const track of s.stream.getAudioTracks()) {
            track.stop();
            s.stream.removeTrack(track);
          }
        }
        problem = "This browser could not start recording. Try Record a tab.";
        const mimeType = output.mime(s.sound);
        if (!mimeType) throw Error();
        const rec = s.rec = new MediaRecorder(s.stream, { mimeType });
        const end = () => { if (valid(s)) stop("The player's tracks changed."); };
        const tracks = new Set(s.stream.getTracks());
        for (const track of tracks) track.addEventListener("ended", end, { once: true });
        // Chromium can dispatch the original addtrack events after
        // captureStream() returns. Stop only if the membership changed.
        const checkTracks = () => {
          if (!valid(s) || !s.stream) return;
          const now = s.stream.getTracks();
          if (now.length !== tracks.size || now.some(track => !tracks.has(track))) end();
        };
        s.stream.addEventListener?.("addtrack", checkTracks);
        s.stream.addEventListener?.("removetrack", checkTracks);
        rec.ondataavailable = e => {
          if (!valid(s) || !e.data?.size || s.finishing) return;
          s.bytes += e.data.size;
          if (s.disk) {
            if (!s.disk.append(e.data)) stop("The drive fell behind. Recording stopped to finish pending writes.");
          } else {
            s.parts.push(e.data);
            if (s.bytes >= output.memoryLimit) stop("Recording reached the 512 MiB memory limit.");
          }
          tick(s);
        };
        rec.onstop = () => finish(s);
        rec.onerror = () => { if (valid(s)) stop("The recorder stopped early."); };
        rec.start(1000);
        s.since = performance.now();
        s.description = (s.sound ? (drm ? "Tab audio on" : "Player audio on") : "Video only") +
          (drm ? " · DRM capture" : "") + (s.disk ? " · Writing to disk" : " · 512 MiB memory limit");
        s.timer = setInterval(() => check(s), 500);
        tick(s);
        render("recording", s.description);
      } catch (error) {
        if (!valid(s)) return;
        cleanup();
        if (error?.userMessage) problem = error.userMessage;
        else if (error?.name === "SecurityError" && canvas) problem = "Browser privacy restrictions prevent recording this canvas.";
        render("ready", error?.name === "AbortError" && !error?.userMessage ? "No file was chosen. Recording has not started." : problem);
      }
    }

    const listeners = [
      [video, "emptied", changed], [video, "ended", changed],
      [video, "encrypted", () => {
        // A panel that has not started yet switches to tab capture on Start.
        if (!live() || session?.tab) return;
        if (running() || state === "opening") protectedVideo();
      }],
      [video, "pause", () => {
        if (state === "recording" && !video.ended) {
          pauseOrResume();
          if (state === "paused") session.autoResume = true;
        }
      }],
      [video, "playing", () => {
        if (state === "paused" && session.autoResume) {
          session.autoResume = false;
          pauseOrResume();
        }
      }],
      [window, "pagehide", close], [document, "fullscreenchange", attach],
      [window, "beforeunload", e => {
        if (running() || state === "stopping") { e.preventDefault(); e.returnValue = true; }
      }],
    ];
    for (const [target, name, fn] of listeners) target.addEventListener(name, fn, true);
    for (const name of ["mousedown", "mouseup", "click", "pointerdown", "pointerup", "keydown"]) {
      host.addEventListener(name, e => e.stopPropagation());
    }
    if (disk) disk.addEventListener("change", () => { if (state === "ready") render("ready", help()); });
    primary.addEventListener("click", e => {
      if (!e.isTrusted) return;
      if (state === "ready") return start();
      if (state === "retry") return save(session);
      if (running()) stop();
    });
    pause.addEventListener("click", e => {
      if (!e.isTrusted || !session) return;
      session.autoResume = false;
      pauseOrResume();
    });
    dismiss.addEventListener("click", e => {
      if (e.isTrusted && state !== "stopping" && (!running() || window.confirm("Discard this unsaved recording?"))) close();
    });
    current = host;
    render("ready", help());
    attach();
    primary.focus({ preventScroll: true });
    onChange();
  }

  return { available: video => !current && available(video), open };
}
