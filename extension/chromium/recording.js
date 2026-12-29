// Shared by the isolated player controls and the visible recorder tab.
// Only an explicit Start click can open a file. Never place recordings in
// a website's storage. Temporary storage is exclusive to the extension.
(() => {
  "use strict";
  const memoryLimit = 512 * 1024 * 1024;
  const maxPending = 32 * 1024 * 1024;
  const temporary = /^session-[a-f0-9-]{36}\.webm$/;

  function name() {
    return "Klippo " + new Date().toISOString().slice(0, 19).replace(/[T:]/g, "-") + " UTC.webm";
  }

  function mime(audio) {
    if (typeof MediaRecorder === "undefined" || !MediaRecorder.isTypeSupported) return "";
    return ["vp8", "vp9"].map(codec => "video/webm;codecs=" + codec + (audio ? ",opus" : ""))
      .concat("video/webm").find(type => MediaRecorder.isTypeSupported(type)) || "";
  }

  function destination() {
    try {
      if (typeof window.showSaveFilePicker === "function" &&
          (window.top === window || window.top.location.origin === location.origin)) return "direct";
    } catch {} // Cross-origin frames cannot use the top-level file picker.
    if (typeof location !== "undefined" && /^(?:chrome|moz)-extension:$/.test(location.protocol) &&
        navigator.storage?.getDirectory && globalThis.crypto?.randomUUID) return "temporary";
    return "";
  }

  // A new extension recorder can clean up a previous crashed tab. Only
  // remove our generated names and only after acquiring their session lock.
  async function tempFile() {
    const root = await navigator.storage.getDirectory();
    const dir = await root.getDirectoryHandle("klippo-recordings", { create: true });
    const file = "session-" + crypto.randomUUID() + ".webm";
    let unlock;
    if (navigator.locks?.request) {
      if (dir.keys) {
        for await (const key of dir.keys()) {
          if (!temporary.test(key)) continue;
          await navigator.locks.request(key, { ifAvailable: true }, async lock => {
            if (lock) await dir.removeEntry(key).catch(() => {});
          });
        }
      }
      await new Promise((resolve, reject) => {
        navigator.locks.request(file, () => new Promise(done => {
          unlock = done;
          resolve();
        })).catch(reject);
      });
    }
    try {
      const handle = await dir.getFileHandle(file, { create: true });
      return { handle, async remove() {
        try { await dir.removeEntry(file); } catch {}
        finally { unlock?.(); }
      } };
    } catch (err) {
      unlock?.();
      throw err;
    }
  }

  async function open(filename, failed) {
    const mode = destination();
    if (!mode) throw Error("No disk destination");
    const temp = mode === "temporary" ? await tempFile() : null;
    const handle = temp?.handle || await window.showSaveFilePicker({
      suggestedName: filename, excludeAcceptAllOption: true,
      types: [{ description: "WebM video", accept: { "video/webm": [".webm"] } }],
    });
    let writer;
    try { writer = await handle.createWritable({ mode: "exclusive" }); }
    catch (err) { await temp?.remove(); throw err; }

    let pending = Promise.resolve(), queued = 0, fault, disposed = false, sealed = false;
    let prefix, first = true, closed = false;
    async function write(chunk) {
      if (disposed || fault) return;
      if (first) {
        first = false;
        // Reserve Duration in an unindexed WebM header. Patch only this
        // prefix at Stop. Never load the full output back into memory.
        const head = chunk.slice(0, 4096);
        const reserved = await globalThis.KlippoMediaHead?.recordingDuration(head, 1).catch(() => null);
        if (reserved && reserved.size === head.size + 11) {
          prefix = head;
          await writer.write(reserved);
          chunk = chunk.slice(head.size);
        }
      }
      if (chunk.size && !disposed) await writer.write(chunk);
    }

    return {
      mode,
      append(chunk) {
        if (disposed || sealed || fault) return false;
        queued += chunk.size;
        pending = pending.then(() => write(chunk)).catch(err => {
          if (disposed || fault) return;
          fault = err;
          failed();
        }).finally(() => { queued -= chunk.size; });
        // Stop and flush a slow volume instead of retaining an unbounded
        // queue of encoded media. This is a backlog limit, not a file limit.
        return queued <= maxPending;
      },
      async finish(elapsed) {
        if (sealed || disposed) throw Error("Recorder closed");
        sealed = true;
        await pending;
        if (fault || disposed) throw fault || Error("Recorder closed");
        if (prefix && elapsed > 0) {
          const patched = await globalThis.KlippoMediaHead.recordingDuration(prefix, elapsed);
          if (patched.size === prefix.size + 11) await writer.write({ type: "write", position: 0, data: patched });
        }
        if (disposed) throw Error("Recorder closed");
        await writer.close();
        closed = true;
        if (!temp) return null;
        const file = await handle.getFile();
        if (!file.size) throw Error("Empty recording");
        return file.slice(0, file.size, "video/webm");
      },
      async dispose() {
        if (disposed) return;
        disposed = true;
        if (!closed) {
          try { await writer.abort(); } catch {}
        }
        await temp?.remove();
      },
    };
  }

  globalThis.KlippoRecording = { memoryLimit, name, mime, destination, open };
})();
