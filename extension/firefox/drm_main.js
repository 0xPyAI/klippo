// Main-world DRM hooks. Report EME sessions (key system and PSSH) to Klippo
// and prefer software Widevine on Chromium so the DRM capture assist and tab
// recording can include protected playback. Hardware PlayReady output cannot
// be captured on Windows. Sites that only accept PlayReady keep it.
(() => {
  "use strict";
  const request = navigator.requestMediaKeySystemAccess;
  let keySystem = "";

  function report(detail) {
    try { window.dispatchEvent(new CustomEvent("klippo-drm-eme", { detail: JSON.stringify(detail) })); } catch {}
  }

  function software(configs) {
    if (!Array.isArray(configs)) return configs;
    return configs.map(config => {
      if (!config || typeof config !== "object") return config;
      const copy = { ...config };
      for (const name of ["audioCapabilities", "videoCapabilities"]) {
        if (!Array.isArray(copy[name])) continue;
        copy[name] = copy[name].map(cap => {
          if (!cap || typeof cap !== "object" || typeof cap.robustness !== "string") return cap;
          if (!/^HW_/i.test(cap.robustness)) return cap;
          // SW_SECURE_CRYPTO is the software path Widevine L3 supports.
          return { ...cap, robustness: "SW_SECURE_CRYPTO" };
        });
      }
      return copy;
    });
  }

  try {
    if (typeof MediaKeySession === "function" && MediaKeySession.prototype.generateRequest) {
      const generate = MediaKeySession.prototype.generateRequest;
      MediaKeySession.prototype.generateRequest = function generateRequest(initDataType, initData) {
        try {
          let bytes = null;
          if (initData instanceof ArrayBuffer) bytes = new Uint8Array(initData);
          else if (ArrayBuffer.isView(initData)) bytes = new Uint8Array(initData.buffer, initData.byteOffset, initData.byteLength);
          if (bytes && bytes.length > 0 && bytes.length <= 131072) {
            let binary = "";
            for (let i = 0; i < bytes.length; i += 4096) binary += String.fromCharCode(...bytes.subarray(i, i + 4096));
            report({ keySystem, pssh: btoa(binary), initDataType: String(initDataType || "cenc").slice(0, 32) });
          }
        } catch {}
        return Reflect.apply(generate, this, arguments);
      };
    }
  } catch {}

  if (typeof request === "function") {
    try {
      navigator.requestMediaKeySystemAccess = function requestMediaKeySystemAccess(system, configs) {
        const name = String(system || "");
        const lower = name.toLowerCase();
        if (lower.includes("playready") || lower.includes("fairplay")) {
          let probe;
          try {
            probe = Reflect.apply(request, navigator, ["com.widevine.alpha",
              [{ initDataTypes: ["cenc"], videoCapabilities: [{ contentType: 'video/mp4; codecs="avc1.42E01E"' }] }]]);
          } catch { probe = null; }
          if (probe && typeof probe.then === "function") {
            return probe.then(
              () => Promise.reject(new DOMException("Klippo prefers software Widevine so it can record protected playback.", "NotSupportedError")),
              () => Reflect.apply(request, navigator, arguments)
            );
          }
          return Reflect.apply(request, navigator, arguments);
        }
        keySystem = name;
        if (lower.includes("widevine")) return Reflect.apply(request, this, [name, software(configs)]);
        return Reflect.apply(request, this, arguments);
      };
    } catch {}
  }
})();
