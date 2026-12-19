"use strict";
const test = require("node:test");
const assert = require("node:assert/strict");
const { loadBackground, plain } = require("./harness");

const page = "https://torupload.com/filedl/sample";
const initial = {
  id: 72, state: "in_progress", startTime: "2026-01-02T03:04:05Z", incognito: false,
  url: page + "#browser-only", finalUrl: "https://cdn.example.org/temporary/archive.zip?temporary=1",
  referrer: page + "?step=3#browser-only", filename: "archive.zip", mime: "application/zip",
};
const saved = { ...initial, state: "complete", filename: "C:\\Downloads\\archive (1).zip", exists: true };

function setup({ session = {}, current = initial, firefox = false, enabled = true, result = "ok", config = {} } = {}) {
  const requests = [];
  const state = { current, enabled };
  const bg = loadBackground({ api: {
    ...(firefox && { "downloads.onDeterminingFilename": undefined }),
    "runtime.getManifest": () => ({ version: "test" }),
    "runtime.sendNativeMessage": async (_, message) => {
      if (message.action === "config") return { status: "ok", ...config };
      requests.push(plain(message));
      if (result === "offline") throw new Error("offline");
      return { status: result, imported: result === "ok" };
    },
    "downloads.search": async ({ id }) => state.current?.id === id ? [state.current] : [],
    "storage.local.get": async () => ({ enabled: state.enabled }),
    "storage.session.get": async () => plain(session),
    "storage.session.set": async (entries) => Object.assign(session, plain(entries)),
  }});
  const downloads = () => bg.calls.filter(c => c.name.startsWith("downloads.")).map(c => c.name);
  const changed = (value) => bg.listeners["downloads.onChanged"][0]({ id: initial.id, state: { current: value } });
  return { bg, requests, state, downloads, changed };
}

test("Chromium keeps the original TorUpload transfer and imports the actual saved name once after a worker restart", async () => {
  const session = {};
  const first = setup({ session });
  await new Promise(resolve => {
    const listener = first.bg.listeners["downloads.onDeterminingFilename"][0];
    assert.equal(listener(initial, resolve), true);
  });
  assert.deepEqual(first.downloads(), []);
  assert.deepEqual(first.requests, []);
  assert.doesNotMatch(JSON.stringify(session), /torupload|archive|temporary|browser-only/);
  assert.ok(session.browserImports[initial.id]);

  const next = setup({ session, current: saved });
  await Promise.all([next.changed("complete"), next.changed("complete")]);
  assert.deepEqual(next.requests, [{
    action: "adopt", path: saved.filename, filename: "archive (1).zip", mime: "application/zip",
    force: false, private: false, url: page, referer: page,
  }]);
  assert.deepEqual(next.downloads(), ["downloads.erase"]);
  assert.deepEqual(session.browserImports, {});
  const final = setup({ session, current: saved });
  await final.changed("complete");
  assert.deepEqual(final.requests, []);
});

test("a redirect can lose the referrer before completion without losing the import", async () => {
  const session = {};
  const external = { ...initial, url: initial.finalUrl };
  const first = setup({ session, current: external });
  await first.bg.context.offer(external);
  const next = setup({ session, current: { ...saved, url: initial.finalUrl, referrer: "" } });
  await next.changed("complete");
  assert.equal(next.requests.length, 1);
  assert.equal(next.requests[0].url, "https://torupload.com/");
  assert.equal(next.requests[0].action, "adopt");
});

test("Firefox handles fast completions, redirects, private windows and referrer-only matches", async () => {
  for (const item of [
    { ...saved, url: saved.finalUrl, incognito: true },
    { ...saved, url: "https://files.torupload.com/get/file?temporary=1", referrer: "", incognito: true },
    { ...saved, url: "https://example.org/file", finalUrl: "https://torupload.com/download/archive.zip", referrer: "", incognito: true },
  ]) {
    const run = setup({ current: item, firefox: true });
    await run.bg.listeners["downloads.onCreated"][0](item);
    assert.equal(run.requests.length, 1);
    assert.equal(run.requests[0].action, "adopt");
    assert.equal(run.requests[0].private, true);
    assert.doesNotMatch(JSON.stringify(run.requests), /temporary|browser-only|post_data|cookies/);
    assert.deepEqual(run.downloads(), ["downloads.erase"]);
  }
});

test("an interrupted, removed, replaced or HTML download never gets imported", async () => {
  for (const patch of [
    { state: "interrupted" }, { exists: false }, { filename: "" }, { startTime: "different" },
    { mime: "text/html; charset=UTF-8" }, { filename: "C:\\Downloads\\error.html" }, { filename: "C:\\Downloads\\page.mht" },
  ]) {
    const run = setup();
    await run.bg.context.offer(initial);
    run.state.current = { ...saved, ...patch };
    await run.changed(run.state.current.state);
    assert.deepEqual(run.requests, []);
    assert.deepEqual(run.downloads(), []);
    assert.equal(run.bg.get("adopting.size"), 0);
  }
  const removed = setup();
  await removed.bg.context.offer(initial);
  await removed.bg.listeners["downloads.onErased"][0](initial.id);
  removed.state.current = saved;
  await removed.changed("complete");
  assert.deepEqual(removed.requests, []);
});

test("TorUpload HTML is skipped even when the browser loses the original file type", async () => {
  for (const first of [{ mime: "Text/HTML; charset=utf-8" }, { mime: "application/xhtml+xml" }, { filename: "page.shtml" }]) {
    const run = setup();
    await run.bg.context.offer({ ...initial, ...first });
    run.state.current = { ...saved, mime: "" };
    await run.changed("complete");
    assert.deepEqual(run.requests, []);
    assert.deepEqual(run.downloads(), []);
    assert.equal(run.bg.get("adopting.size"), 0);
  }
});

test("capture switches, prevent key, ignored files and offline hosts leave the browser in control", async () => {
  for (const result of ["ignored", "offline", "error"]) {
    const run = setup({ current: saved, result });
    assert.equal(await run.bg.context.offer(initial), false);
    assert.equal(run.requests[0].action, "adopt");
    assert.deepEqual(run.downloads(), []);
  }
  for (const enabled of [false, true]) {
    const run = setup({ enabled });
    await run.bg.context.offer(initial);
    run.state.enabled = !enabled;
    run.state.current = saved;
    await run.changed("complete");
    assert.deepEqual(run.requests, []);
    assert.deepEqual(run.downloads(), []);
  }
  const prevented = setup({ current: saved, config: { keys: { prevent: { enabled: true, alt: true } } } });
  prevented.bg.get("keysNow = { alt: true, time: Date.now() }");
  await prevented.bg.context.offer(initial);
  assert.deepEqual(prevented.requests, []);
  assert.deepEqual(prevented.downloads(), []);
});

test("TorUpload forms and page fetches never trigger a second download, even with fetched attachments enabled", async () => {
  const { bg, requests } = setup({ config: { capture_fetched: true } });
  bg.listeners["webRequest.onBeforeRequest"][0]({
    url: page, method: "POST", requestId: "form", requestBody: { formData: { step: ["one"] } },
  });
  bg.listeners["webRequest.onBeforeRequest"][0]({
    url: initial.finalUrl, initiator: page, method: "POST", requestId: "cross-site", requestBody: { formData: { step: ["two"] } },
  });
  assert.equal(bg.get("typeof formBodies"), "undefined");
  assert.doesNotMatch(bg.get("JSON.stringify([...formRoutes])"), /temporary=1|step|browser-only/);
  const response = {
    type: "xmlhttprequest", method: "GET", statusCode: 200, tabId: 12, requestId: "attachment",
    url: initial.finalUrl, documentUrl: page,
    responseHeaders: [{ name: "Content-Disposition", value: 'attachment; filename="archive.zip"' }, { name: "Content-Type", value: "application/zip" }],
  };
  await bg.context.maybeCaptureAttachment(response);
  assert.deepEqual(requests, []);
  await bg.context.maybeCaptureAttachment({ ...response, documentUrl: "https://example.org", url: "https://example.org/regular.zip" });
  assert.equal(requests[0].action, "download");
});

test("the context menu opens the interactive file page in the same browser window", async () => {
  const { bg, requests } = setup();
  const click = bg.listeners["contextMenus.onClicked"][0];
  await click({ menuItemId: "klippo-download", linkUrl: initial.url }, { id: 4, windowId: 8 });
  assert.deepEqual(plain(bg.calls.find(c => c.name === "tabs.create").args[0]), { url: initial.url, windowId: 8 });
  assert.deepEqual(requests, []);
});

test("lookalike domains still follow normal direct-download capture", async () => {
  for (const host of ["nottorupload.com", "torupload.com.example.org", "torupload.com@other.example.org"]) {
    const item = { ...initial, url: "https://" + host + "/filedl/sample", referrer: "" };
    const run = setup({ current: item });
    assert.equal(await run.bg.context.offer(item), true);
    assert.equal(run.requests[0].action, "download");
    assert.deepEqual(run.downloads(), ["downloads.cancel", "downloads.erase"]);
  }
});

test("browser-made files still import without forwarding inline file contents", async () => {
  for (const url of ["data:application/zip;base64,ZmFrZQ==", "blob:https://example.org/generated"]) {
    const item = { ...saved, url, finalUrl: "", referrer: "https://example.org/" };
    const run = setup({ current: item });
    await run.bg.context.offer(item);
    assert.equal(run.requests[0].action, "adopt");
    assert.equal(run.requests[0].url, url.split(",")[0]);
    assert.deepEqual(run.downloads(), ["downloads.erase"]);
  }
});
