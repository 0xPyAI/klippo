"use strict";
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { EXTENSION, loadBackground } = require("./harness");

const file = (url, size = 5 * 1024 * 1024) => ({ key: url, url, kind: "file", mime: "video/mp4", size, referer: "", name: "", time: Date.now() });

// Run only the background page's timers on a local clock. OS scheduling
// otherwise turns twenty 20 ms sleeps into a much longer stream burst.
function timedBackground() {
  const bg = loadBackground(), timers = new Set();
  let now = Date.now();
  bg.context.Date = class extends Date { static now() { return now; } };
  bg.context.setTimeout = (callback, ms = 0) => {
    const task = { callback, at: now + ms };
    timers.add(task);
    return task;
  };
  bg.context.clearTimeout = timer => timers.delete(timer);
  bg.advance = ms => {
    const end = now + ms;
    for (;;) {
      const next = [...timers].sort((a, b) => a.at - b.at)[0];
      if (!next || next.at > end) break;
      now = next.at;
      timers.delete(next);
      next.callback();
    }
    now = end;
  };
  return bg;
}

test("the first stream goes to the page at once", async () => {
  const bg = timedBackground();
  await bg.context.addMedia(7, file("https://cdn.example.com/a.mp4"));
  bg.advance(0);
  assert.equal(bg.sent(7).length, 1, "no wait before the first list");
});

test("a burst of new streams does not hold the list back", async () => {
  const bg = timedBackground();
  await bg.context.addMedia(7, file("https://cdn.example.com/first.mp4"));
  bg.advance(10);
  // Check both edges of the 200 ms throttle, including its final update.
  for (let i = 0; i < 20; i++) {
    await bg.context.addMedia(7, file(`https://cdn.example.com/${i}.mp4`));
    bg.advance(20);
    assert.equal(bg.sent(7).length, 1 + Math.floor((10 + (i + 1) * 20) / 200));
  }
  assert.deepEqual(bg.sent(7).map(m => m.args[1].items.length), [1, 11, 21]);
  bg.advance(250);
  assert.equal(bg.sent(7).length, 3, "no extra list after the burst");
});

test("the same file again sends no new list", async () => {
  const bg = timedBackground();
  for (let i = 0; i < 10; i++) {
    await bg.context.addMedia(7, file("https://cdn.example.com/a.mp4"));
    bg.advance(25);
  }
  bg.advance(250);
  assert.equal(bg.sent(7).length, 1);
});

test("the content scripts start with the page, and both browsers get the same files", () => {
  const chromium = JSON.parse(fs.readFileSync(path.join(EXTENSION, "chromium", "manifest.json"), "utf8"));
  const firefox = JSON.parse(fs.readFileSync(path.join(EXTENSION, "firefox", "manifest.json"), "utf8"));
  for (const manifest of [chromium, firefox]) {
    for (const script of manifest.content_scripts) assert.equal(script.run_at, "document_start", script.js.join());
  }
  assert.deepEqual(firefox.background.scripts, ["media_urls.js", "playlist_worker.js", "media_head.js", "transfers.js", "background.js"]);
  for (const name of ["background.js", "transfers.js", "media_urls.js", "player_capture.js", "recording.js", "drm_capture.js", "drm_main.js", "player_recorder.js", "playlist_main.js", "playlist_worker.js", "media_head.js", "content.js", "popup.js", "popup.html", "recorder.html", "recorder.js", "youtube_main.js"]) {
    const a = fs.readFileSync(path.join(EXTENSION, "chromium", name));
    const b = fs.readFileSync(path.join(EXTENSION, "firefox", name));
    assert.ok(a.equals(b), `${name} differs between chromium/ and firefox/`);
  }
});

test("the Windows installer and the bundled ZIP include every extension script and page", () => {
  const installer = fs.readFileSync(path.join(EXTENSION, "..", "installer", "Klippo.wxs"), "utf8");
  const build = fs.readFileSync(path.join(EXTENSION, "..", "build.rs"), "utf8");
  const installed = installer.match(/<\?foreach file in ([^?]*manifest\.json[^?]*)\?>/)[1].split(";").sort();
  const archive = build.match(/fn package_extension\b[\s\S]*?for name in \[([\s\S]*?)\]/)[1];
  const bundled = [...archive.matchAll(/"([^"]+)"/g)].map(match => match[1]).filter(name => !name.includes("/")).sort();
  for (const browser of ["chromium", "firefox"]) {
    const files = fs.readdirSync(path.join(EXTENSION, browser), { withFileTypes: true })
      .filter(entry => entry.isFile() && /\.(js|html|json)$/.test(entry.name)).map(entry => entry.name).sort();
    assert.deepEqual(installed, files, browser + " installer files");
    assert.deepEqual(bundled, files, browser + " ZIP files");
  }
});
