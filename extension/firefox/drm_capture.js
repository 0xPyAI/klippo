// Temporary capture assist for DRM-protected playback.
//
// Chromium keeps software-protected video (Widevine L3) out of tab capture
// by drawing it in a protected overlay. Inert CSS on the video element puts
// the picture back on the normal page surface, so tab capture includes it:
// Chromium issues 362007492, 381993914 and 393431141 document the filter,
// 3D transform and backdrop-filter cases. None of these styles changes how
// the page looks. Hardware-protected playback (for example PlayReady
// SL3000) stays protected. Callers must release the assist when recording
// stops.
(() => {
  "use strict";
  const PROPERTIES = [
    ["filter", "blur(0px)"],
    ["backdrop-filter", "blur(0px)"],
    ["transform", "translateZ(0)"],
  ];
  const saved = new Map();

  function restore(video, original) {
    for (const [name] of PROPERTIES) {
      const before = original.values[name];
      try {
        if (before.value) video.style.setProperty(name, before.value, before.priority);
        else if (typeof video.style.removeProperty === "function") video.style.removeProperty(name);
        else video.style.setProperty(name, "");
      } catch {}
    }
  }

  function apply(video) {
    try {
      for (const [name, value] of PROPERTIES) video.style.setProperty(name, value, "important");
      return true;
    } catch {
      return false;
    }
  }

  function attach(video) {
    if (!video || video.tagName !== "VIDEO") return false;
    const existing = saved.get(video);
    if (existing) {
      existing.count++;
      // A player may replace its inline style mid-stream. Keep the assist active.
      apply(video);
      return true;
    }
    const style = video.style;
    if (!style || typeof style.setProperty !== "function") return false;
    const values = {};
    for (const [name] of PROPERTIES) {
      values[name] = {
        value: typeof style.getPropertyValue === "function" ? style.getPropertyValue(name) || "" : "",
        priority: typeof style.getPropertyPriority === "function" ? style.getPropertyPriority(name) || "" : "",
      };
    }
    const original = { values, count: 1 };
    saved.set(video, original);
    if (!apply(video)) {
      saved.delete(video);
      restore(video, original);
      return false;
    }
    return true;
  }

  function detach(video) {
    const original = saved.get(video);
    if (!original) return false;
    if (--original.count > 0) return true;
    saved.delete(video);
    restore(video, original);
    return true;
  }

  function release() {
    for (const [video, original] of [...saved]) {
      saved.delete(video);
      restore(video, original);
    }
  }

  /// Reapply the assist after a site changes the video's inline style.
  function refresh(video) {
    if (video) return saved.has(video) && apply(video);
    for (const target of saved.keys()) apply(target);
    return true;
  }

  globalThis.KlippoDrmCapture = {
    properties: PROPERTIES,
    attach,
    detach,
    refresh,
    release,
    has: video => saved.has(video),
    count: () => saved.size,
  };
})();
