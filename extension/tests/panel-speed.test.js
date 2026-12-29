"use strict";
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { EXTENSION, loadBackground, sleep } = require("./harness");

const file = (url, size = 5 * 1024 * 1024) => ({ key: url, url, kind: "file", mime: "video/mp4", size, referer: "", name: "", time: Date.now() });

test("the first stream goes to the page at once", async () => {
  const bg = loadBackground();
  const start = Date.now();
  await bg.context.addMedia(7, file("https://cdn.example.com/a.mp4"));
  await sleep(40);
  assert.equal(bg.sent(7).length, 1);
  assert.ok(bg.sent(7)[0].time - start < 40, "no wait before the first list");
});

test("a burst of new streams does not hold the list back", async () => {
  const bg = loadBackground();
  await bg.context.addMedia(7, file("https://cdn.example.com/first.mp4"));
  await sleep(10);
  // One new stream each 20 ms for 400 ms. A timer that restarts at each
  // change sent nothing until the burst ended.
  for (let i = 0; i < 20; i++) {
    await bg.context.addMedia(7, file(`https://cdn.example.com/${i}.mp4`));
    await sleep(20);
  }
  const during = bg.sent(7).length;
  assert.ok(during >= 2, `lists sent during the burst: ${during}`);
  assert.ok(during <= 4, `at most one list in 200 ms: ${during}`);
  await sleep(250);
  const last = bg.sent(7).at(-1).args[1].items;
  assert.equal(last.length, 21, "the last list has every stream");
});

test("the same file again sends no new list", async () => {
  const bg = loadBackground();
  for (let i = 0; i < 10; i++) {
    await bg.context.addMedia(7, file("https://cdn.example.com/a.mp4"));
    await sleep(25);
  }
  await sleep(250);
  assert.equal(bg.sent(7).length, 1);
});

test("the content scripts start with the page, and both browsers get the same files", () => {
  const chromium = JSON.parse(fs.readFileSync(path.join(EXTENSION, "chromium", "manifest.json"), "utf8"));
  const firefox = JSON.parse(fs.readFileSync(path.join(EXTENSION, "firefox", "manifest.json"), "utf8"));
  for (const manifest of [chromium, firefox]) {
    for (const script of manifest.content_scripts) assert.equal(script.run_at, "document_start", script.js.join());
  }
  assert.deepEqual(firefox.background.scripts, ["media_urls.js", "playlist_worker.js", "media_head.js", "transfers.js", "background.js"]);
  for (const name of ["background.js", "transfers.js", "media_urls.js", "player_capture.js", "recording.js", "player_recorder.js", "playlist_main.js", "playlist_worker.js", "media_head.js", "content.js", "popup.js", "popup.html", "recorder.html", "recorder.js", "youtube_main.js"]) {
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
