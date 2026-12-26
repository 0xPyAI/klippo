"use strict";
const test = require("node:test");
const assert = require("node:assert/strict");
const { loadBackground, plain } = require("./harness");

const direct = {
  id: 21, state: "in_progress", startTime: "2026-01-01T00:00:00Z", filename: "report.zip",
  referrer: "https://site.example/account?hidden=1#fragment", url: "https://files.example/report.zip",
  mime: "application/zip", totalBytes: 2000, bytesReceived: 500,
};
const signed = { ...direct, url: direct.url + "?X-Amz-Signature=transient" };
const completed = item => ({ ...item, filename: "C:\\Downloads\\report.zip", fileSize: 2000, state: "complete", exists: true });

function setup({ session = {}, browserSites = [], initial = signed, receipt = true } = {}) {
  const state = { item: initial, response: "ok", allowed: true, receipt, enabled: true };
  const host = [];
  const reports = [];
  let connections = 0;
  const bg = loadBackground({ api: {
    "runtime.getManifest": () => ({ version: "1.9.3" }),
    "tabs.get": async id => ({ id, incognito: id === state.privateTab }),
    "runtime.sendNativeMessage": async (_, msg) => {
      if (msg.action === "config") return { status: "ok", extension_build: 12 };
      if (msg.action === "ping") return { status: "ok" };
      host.push(plain(msg));
      if (msg.action === "download") state.onDownload?.();
      if (msg.action === "check-capture") await state.onCheck?.();
      if (msg.action === "check-capture") return { status: state.allowed ? "ok" : "ignored" };
      if (state.response === "offline") throw new Error("No host");
      if (msg.action === "adopt") state.onImport?.();
      return { status: state.response, imported: state.receipt };
    },
    "runtime.connectNative": () => {
      ++connections;
      return { onDisconnect: { addListener() {} }, postMessage(message) { reports.push(plain(message)); }, disconnect() {} };
    },
    "downloads.search": async ({ id }) => {
      if (state.searchOffline || id === state.failingId) throw new Error("Temporary browser error");
      if (state.search) return state.search(id);
      return state.item?.id === id ? [state.item] : [];
    },
    "downloads.cancel": async id => {
      bg.calls.push({ name: "downloads.cancel", args: [id] });
      if (state.cancel) return state.cancel();
      if (state.item?.id === id && state.item.state === "in_progress") {
        state.item = { ...state.item, state: "interrupted", error: "USER_CANCELED" };
      }
    },
    "storage.local.get": async () => ({ browserSites, enabled: state.enabled }),
    "storage.local.set": async changes => Object.assign(state, changes),
    "storage.session.get": async () => plain(session),
    "storage.session.set": async o => Object.assign(session, plain(o)),
  }});
  const send = (type, data = {}, sender = {}) => bg.context.handleMessage({ type, ...data }, sender);
  const finish = async (delta = {}) => {
    state.item = { ...completed(state.item), ...delta };
    return bg.listeners["downloads.onChanged"][0]({ id: state.item.id, state: { current: state.item.state } });
  };
  const stop = () => bg.get("clearTimeout(progressTimer);progressTimer = null;");
  const poll = () => { stop(); return bg.context.reportProgress(); };
  return { state, host, reports, connections: () => connections, bg, send, finish, poll, stop,
    start: () => bg.context.offer(state.item),
    calls: () => bg.calls.filter(c => c.name.startsWith("downloads.")).map(c => c.name) };
}

test("POST redirects and expiring links finish in the browser without replaying form data or forwarding temporary addresses", async t => {
  for (const mode of ["form", "signed", "site"]) {
    const session = {};
    const env = setup({ session, initial: mode === "signed" ? signed : direct, browserSites: mode === "site" ? ["site.example"] : [] });
    t.after(env.stop);
    const { bg } = env;
    if (mode === "form") {
      const form = "https://site.example/get?private=secret";
      bg.listeners["webRequest.onBeforeRequest"][0]({ method: "POST", url: form, requestBody: { formData: { x: ["sensitive"] } } });
      bg.listeners["webRequest.onBeforeRedirect"][0]({ method: "POST", url: form, redirectUrl: direct.url });
      assert.doesNotMatch(bg.get("JSON.stringify([...browserRoutes])"), /sensitive|secret/);
    }
    assert.equal(await env.start(), false);
    assert.deepEqual(env.calls(), []);
    assert.deepEqual(env.host.map(m => m.action), ["check-capture"]);
    assert.doesNotMatch(JSON.stringify(session), /report\.zip|example|transient|secret/);
    await env.finish();
    assert.deepEqual(env.calls(), ["downloads.erase"]);
    assert.equal(env.host[1].file_size, 2000);
    assert.equal(env.host[1].action, "adopt");
    assert.doesNotMatch(JSON.stringify(env.host), /cookies|post_data|transient|hidden=|fragment|sensitive|secret/);
  }
});

test("regular files keep native capture and per-site preferences match only the selected host", async t => {
  const env = setup({ initial: direct, browserSites: ["other.site.example"] });
  t.after(env.stop);
  assert.equal(await env.start(), true);
  assert.equal(env.host[0].action, "download");
  assert.equal(env.host[0].file_size, direct.totalBytes);
  assert.deepEqual(env.calls(), ["downloads.cancel", "downloads.erase"]);
});

test("an ignored file is never reported as active or imported", async t => {
  const env = setup();
  t.after(env.stop);
  env.state.allowed = false;
  await env.start();
  await env.finish();
  assert.equal(env.host.length, 1);
  assert.equal(env.reports.length, 0);
  assert.match((await env.send("capture-diagnostics")).recent[0].text, /exception/);
});

test("a fast direct download completed during handoff stays in the browser", async t => {
  const env = setup({ initial: direct });
  t.after(env.stop);
  env.state.onDownload = () => { env.state.item = completed(direct); };
  assert.equal(await env.start(), false);
  assert.deepEqual(env.calls(), []);
  assert.match((await env.send("capture-diagnostics")).recent[0].text, /finished during handoff/);
});

test("progress uses a single port, omits private filenames and sends an empty snapshot on completion", async t => {
  for (const incognito of [false, true]) {
    const env = setup({ initial: { ...signed, incognito } });
    t.after(env.stop);
    await env.start();
    await env.poll();
    env.state.item = { ...env.state.item, bytesReceived: 1500, paused: true };
    await env.poll();
    assert.equal(env.connections(), 1);
    assert.equal(env.reports[0].browser_activity.files[0].filename, incognito ? "" : "report.zip");
    assert.equal(env.reports[1].browser_activity.files[0].received, 1500);
    assert.equal(env.reports[1].browser_activity.files[0].paused, true);
    assert.doesNotMatch(JSON.stringify(env.reports), /signature|example|hidden|transient/i);
    const sample = { ...env.state.item, id: 88, paused: false };
    env.bg.context.progressRow(sample, {}, 1000);
    assert.equal(env.bg.context.progressRow({ ...sample, bytesReceived: 2000 }, {}, 2000).speed, 500);
    await env.finish();
    assert.deepEqual(env.reports.at(-1).browser_activity.files, []);
    if (incognito) assert.equal((await env.send("capture-diagnostics")).recent.length, 0);
  }
});

test("a legacy delivery acknowledgement never erases the browser entry", async t => {
  const env = setup({ receipt: false });
  t.after(env.stop);
  await env.start();
  await env.finish();
  assert.deepEqual(env.calls(), []);
  const info = await env.send("capture-diagnostics");
  assert.match(info.recent[0].text, /did not confirm/);
  assert.equal(info.actions.length, 0);
});

test("an offline import can be retried exactly once from the popup after the worker sleeps", async t => {
  const session = {};
  const first = setup({ session });
  t.after(first.stop);
  await first.start();
  first.state.response = "offline";
  await first.finish();
  assert.deepEqual(first.calls(), []);
  const next = setup({ session, initial: completed(signed) });
  t.after(next.stop);
  const info = await next.send("capture-diagnostics");
  assert.equal(info.actions[0].kind, "import");
  assert.doesNotMatch(JSON.stringify(session), /report\.zip|hidden|example|transient/);
  assert.equal((await next.send("recover-download", { id: 21 }, { tab: { id: 4 } })).ok, false);
  const outcomes = await Promise.all([next.send("recover-download", { id: 21 }), next.send("recover-download", { id: 21 })]);
  assert.equal(outcomes.filter(o => o.ok).length, 1);
  assert.deepEqual(next.calls(), ["downloads.erase"]);
  assert.equal(next.host.length, 1);
  assert.equal((await next.send("capture-diagnostics")).actions.length, 0);
});

test("resume uses the original browser job and declines a replaced job", async t => {
  for (const replaced of [false, true]) {
    const env = setup();
    t.after(env.stop);
    await env.start();
    await env.finish({ state: "interrupted", canResume: true });
    assert.equal((await env.send("capture-diagnostics")).actions[0].kind, "resume");
    if (replaced) env.state.item.startTime = "changed";
    const reply = await env.send("recover-download", { id: 21 });
    assert.equal(reply.ok, !replaced);
    if (!replaced) await env.finish();
    assert.deepEqual(env.calls(), replaced ? [] : ["downloads.resume", "downloads.erase"]);
  }
});

test("resuming in the browser restores tracking even if completion is the first event", async t => {
  for (const event of ["in_progress", "complete"]) {
    const env = setup();
    t.after(env.stop);
    await env.start();
    await env.finish({ state: "interrupted", canResume: true });
    assert.equal((await env.send("capture-diagnostics")).actions.length, 1);
    await env.finish({ state: event });
    await env.finish();
    assert.deepEqual(env.calls(), ["downloads.erase"]);
    assert.equal(env.host.filter(msg => msg.action === "adopt").length, 1);
    assert.equal((await env.send("capture-diagnostics")).actions.length, 0);
  }
});

test("deleting an interrupted job in the browser removes its recovery action", async t => {
  const session = {};
  const env = setup({ session });
  t.after(env.stop);
  await env.start();
  await env.finish({ state: "interrupted", canResume: true });
  await env.bg.listeners["downloads.onErased"][0](21);
  assert.equal((await env.send("capture-diagnostics")).actions.length, 0);
  assert.deepEqual(session.browserRecovery, {});
  assert.deepEqual(env.calls(), []);
});

test("a temporary browser error retains a retry action and waits for the final filename", async t => {
  const env = setup({ initial: { ...signed, filename: "" } });
  t.after(env.stop);
  await env.start();
  assert.equal(env.host.length, 0);
  env.state.searchOffline = true;
  await env.finish();
  env.state.searchOffline = false;
  const activity = await env.send("capture-diagnostics");
  assert.equal(activity.actions[0].kind, "import");
  assert.equal((await env.send("recover-download", { id: 21 })).ok, true);
  assert.equal(env.host[0].filename, "report.zip");
  assert.deepEqual(env.calls(), ["downloads.erase"]);
});

test("a stale interrupt cannot lose a completed job or erase a replacement download after import", async t => {
  for (const replaced of [true, false]) {
    const env = setup();
    t.after(env.stop);
    await env.start();
    env.state.item = completed(signed);
    if (replaced) env.state.onImport = () => { env.state.item = { ...direct, startTime: "later" }; };
    await env.bg.listeners["downloads.onChanged"][0]({ id: 21, state: { current: "interrupted" } });
    assert.equal(env.host.filter(req => req.action === "adopt").length, 1);
    assert.deepEqual(env.calls(), replaced ? [] : ["downloads.erase"]);
  }
});

test("temporary query keys are exact and browser-owned on the original or final URL", async t => {
  const env = setup({ initial: direct });
  t.after(env.stop);
  for (const key of ["token", "Access_Token", "auth_key", "EXPire", "Policy", "Key-Pair-Id",
    "X-Amz-Credential", "X-Amz-Security-Token", "X-Goog-Expires", "hdnea", "hdnts", "oneTimeToken", "%74oken"]) {
    assert.equal(env.bg.context.temporaryLink(direct.url + "?" + key + "=sensitive"), true, key);
  }
  for (const query of ["id=token", "key=1", "design=2", "tokenize=3", "file=expires.pdf", "id=1#?sig=x"]) {
    assert.equal(env.bg.context.temporaryLink(direct.url + "?" + query), false, query);
  }
  env.state.item = { ...direct, finalUrl: direct.url + "?token=secret" };
  assert.equal(await env.start(), false);
  await env.finish();
  assert.deepEqual(env.host.map(m => m.action), ["check-capture", "adopt"]);
  assert.doesNotMatch(JSON.stringify(env.host), /secret|token|cookies|hidden/);
});

test("selected sites survive stripped referrers, click-only downloads and successive redirects", async t => {
  for (const source of ["initiator", "documentUrl", "originUrl", "click", "url"]) {
    const env = setup({ initial: { ...direct, referrer: "" }, browserSites: ["site.example"] });
    t.after(env.stop);
    const { bg } = env;
    if (source === "click") {
      await env.send("link-click", { url: direct.url }, { tab: { id: 7, url: direct.referrer } });
    } else {
      const start = { method: "GET", url: "https://before.example/get?private=secret", [source]: direct.referrer };
      bg.listeners["webRequest.onBeforeRequest"][0](start);
      const hop = "https://middle.example/get?step=secret";
      bg.listeners["webRequest.onBeforeRedirect"][0]({ ...start, redirectUrl: hop });
      bg.listeners["webRequest.onBeforeRedirect"][0]({ method: "GET", url: hop, redirectUrl: direct.url });
    }
    assert.equal(await env.start(), false, source);
    await env.finish();
    assert.deepEqual(env.host.map(m => m.action), ["check-capture", "adopt"]);
    assert.doesNotMatch(bg.get("JSON.stringify([...browserRoutes])"), /secret|hidden|fragment/);
    assert.doesNotMatch(JSON.stringify(env.host), /secret|cookies|hidden|fragment/);
  }
});

test("an opt-in origin on a direct navigation is respected without a download referrer", async t => {
  const env = setup({ initial: { ...direct, referrer: "" }, browserSites: ["site.example"] });
  t.after(env.stop);
  env.bg.listeners["webRequest.onBeforeRequest"][0]({ url: direct.url, method: "GET", initiator: direct.referrer });
  assert.equal(await env.start(), false);
  await env.finish();
  assert.equal(env.host[1].action, "adopt");
});

test("private form and click decisions do not affect a normal download of the same path", async t => {
  const env = setup({ initial: { ...direct, referrer: "" }, browserSites: ["site.example"] });
  t.after(env.stop);
  await env.send("link-click", { url: direct.url }, { tab: { id: 7, incognito: true, url: direct.referrer } });
  env.bg.listeners["webRequest.onBeforeRequest"][0]({ url: direct.url, method: "POST", incognito: true });
  assert.equal(await env.start(), true);
  assert.equal(env.host[0].action, "download");
});

test("session-bound attachments stay in the browser without suppressing ordinary GETs or media", async t => {
  for (const [name, value, protect] of [
    ["Cache-Control", "no-store, max-age=0", true],
    ["Cache-Control", "private, max-age=300", true],
    ["Vary", "Accept-Encoding, Cookie", true],
    ["Vary", "Authorization", true],
    ["Vary", "Accept-Encoding, X-Cookie-Name", false],
    ["Cache-Control", "public, max-age=0", false],
  ]) {
    const env = setup({ initial: direct });
    t.after(env.stop);
    const { bg } = env;
    const details = {
      url: direct.url, method: "GET", statusCode: 200, type: "main_frame", tabId: 5, requestId: "file",
      responseHeaders: [{ name: "Content-Disposition", value: "attachment; filename=report.zip" },
        { name: "Content-Type", value: "application/zip" }, { name, value }],
    };
    bg.listeners["webRequest.onHeadersReceived"][0](details);
    assert.equal(await env.start(), !protect, value);
    if (protect) {
      await env.finish();
      assert.deepEqual(env.host.map(m => m.action), ["check-capture", "adopt"]);
      assert.doesNotMatch(JSON.stringify(env.host), /cookies|hidden|authorization/i);
    }
    const video = { ...details, type: "media", url: "https://files.example/movie.mp4?token=sensitive",
      responseHeaders: [{ name: "Content-Type", value: "video/mp4" }, { name: "Content-Length", value: "2000000" }, { name, value }] };
    assert.ok(bg.context.classify(video));
  }
});

test("a rejected browser cancellation releases the filename prompt and preserves the live job", async t => {
  const env = setup({ initial: direct });
  t.after(env.stop);
  env.state.cancel = () => { throw new Error("busy"); };
  let suggested = 0;
  env.bg.listeners["downloads.onDeterminingFilename"][0](direct, () => { ++suggested; });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(suggested, 1);
  assert.deepEqual(env.calls(), ["downloads.cancel"]);
  assert.match((await env.send("capture-diagnostics")).recent[0].text, /browser|cancel/i);
});

test("only a confirmed cancellation of the same download can erase browser history", async t => {
  for (const change of [{}, { state: "interrupted", error: "NETWORK_FAILED" },
    { state: "interrupted", error: "USER_CANCELED", startTime: "different" }, { state: "complete" }]) {
    const env = setup({ initial: direct });
    t.after(env.stop);
    env.state.cancel = () => { env.state.item = { ...direct, ...change }; };
    await env.start();
    assert.deepEqual(env.calls(), ["downloads.cancel"]);
  }
});

test("a stale direct event cannot send a completed or replacement job or cancel a reused ID", async t => {
  for (const timing of ["before", "during"]) {
    for (const replacement of [completed(direct), { ...direct, startTime: "different" }, null]) {
      const env = setup({ initial: direct });
      t.after(env.stop);
      const replace = () => { env.state.item = replacement; };
      if (timing === "before") replace();
      else env.state.onDownload = replace;
      assert.equal(await env.bg.context.offer(direct), false);
      assert.deepEqual(env.calls(), []);
      assert.equal(env.host.length, timing === "before" ? 0 : 1);
    }
  }
});

test("Firefox Date start times still identify the same transfer after a browser session round trip", async t => {
  const session = {};
  const first = setup({ session, initial: { ...signed, startTime: new Date(signed.startTime) } });
  t.after(first.stop);
  await first.start();
  first.stop();
  const next = setup({ session, initial: { ...signed, startTime: new Date(signed.startTime) } });
  t.after(next.stop);
  await next.finish();
  assert.deepEqual(next.host.map(m => m.action), ["adopt"]);
  assert.deepEqual(next.calls(), ["downloads.erase"]);
});

test("recovery follows the browser state when a completion overtakes a failed interruption lookup", async t => {
  const env = setup();
  t.after(env.stop);
  await env.start();
  env.state.searchOffline = true;
  await env.finish({ state: "interrupted", canResume: true });
  env.state.item = completed(signed);
  env.state.searchOffline = false;
  assert.equal((await env.send("capture-diagnostics")).actions[0]?.kind, "import");
  assert.equal((await env.send("recover-download", { id: 21 })).ok, true);
  assert.deepEqual(env.host.map(m => m.action), ["check-capture", "adopt"]);
  assert.deepEqual(env.calls(), ["downloads.erase"]);
});

test("a transient error on one transfer does not block progress for the next one", async t => {
  const env = setup();
  t.after(env.stop);
  await env.start();
  env.state.item = { ...signed, id: 22 };
  await env.start();
  env.state.failingId = 21;
  await env.poll();
  assert.equal(env.reports[0]?.browser_activity.files[0]?.received, 500);
  assert.equal(env.bg.get("adopting.size"), 2);
});

test("turning capture off releases pending jobs even when it is switched on again before the next poll", async t => {
  for (const duringCheck of [false, true]) {
    const session = {};
    const env = setup({ session });
    t.after(env.stop);
    const toggle = async () => {
      await env.send("set-enabled", { enabled: false });
      await env.send("set-enabled", { enabled: true });
    };
    if (duringCheck) env.state.onCheck = toggle;
    await env.start();
    if (!duringCheck) await toggle();
    await env.finish();
    assert.deepEqual(env.host.map(m => m.action), ["check-capture"]);
    assert.deepEqual(env.calls(), []);
    assert.deepEqual(session.browserImports || {}, {});
    assert.equal(env.bg.get("progressTimer"), null);
  }
});

test("context-menu navigation from a selected site keeps its choice without a new-tab referrer", async t => {
  const env = setup({ initial: { ...direct, referrer: "" }, browserSites: ["site.example"] });
  t.after(env.stop);
  await env.bg.listeners["contextMenus.onClicked"][0](
    { menuItemId: "klippo-download", linkUrl: direct.url }, { id: 2, windowId: 8, url: direct.referrer });
  assert.ok(env.bg.calls.some(c => c.name === "tabs.create" && c.args[0].url === direct.url));
  assert.equal(await env.start(), false);
  await env.finish();
  assert.deepEqual(env.host.map(m => m.action), ["check-capture", "adopt"]);
});

test("a browser-owned attachment arriving as other retains its initiating site", async t => {
  const env = setup({ initial: { ...direct, referrer: "" }, browserSites: ["site.example"] });
  t.after(env.stop);
  const details = {
    url: direct.url, method: "GET", statusCode: 200, type: "other", tabId: 5, requestId: "attachment",
    initiator: direct.referrer, responseHeaders: [{ name: "Content-Disposition", value: "attachment; filename=report.zip" }],
  };
  env.bg.listeners["webRequest.onHeadersReceived"][0](details);
  assert.equal(await env.start(), false);
  await env.finish();
  assert.deepEqual(env.host.map(m => m.action), ["check-capture", "adopt"]);
});

test("site changes apply immediately and redirect decisions expire without storing queries", async t => {
  const env = setup({ initial: { ...direct, referrer: "" } });
  t.after(env.stop);
  const { bg } = env;
  const change = hosts => bg.listeners["storage.onChanged"][0]({ browserSites: { newValue: hosts } }, "local");
  change(["site.example"]);
  bg.listeners["webRequest.onBeforeRedirect"][0]({ url: direct.referrer, redirectUrl: direct.url, method: "GET" });
  assert.equal(bg.context.transferMode(env.state.item), "chosen");
  change([]);
  assert.equal(bg.context.transferMode(env.state.item), "");
  for (let id = 0; id < 80; ++id) {
    bg.listeners["webRequest.onBeforeRequest"][0]({ method: "POST", url: direct.url + id + "?secret=1#private" });
  }
  assert.equal(bg.get("browserRoutes.size"), 64);
  assert.doesNotMatch(bg.get("JSON.stringify([...browserRoutes])"), /secret|fragment|hidden|#private/);
  assert.equal(bg.context.routeMode(direct.url + "79", false), "form");
  bg.get("for (const entry of browserRoutes.values()) entry.time -= 120001");
  assert.equal(bg.context.routeMode(direct.url + "79", false), "");
  assert.equal(await env.start(), true);
});

test("an interrupted lookup cannot hide a later completion or adopt twice", async t => {
  const env = setup();
  t.after(env.stop);
  await env.start();
  let release, signal;
  const paused = new Promise(resolve => { release = resolve; });
  const entered = new Promise(resolve => { signal = resolve; });
  let first = true;
  env.state.search = async () => {
    if (!first) return [env.state.item];
    first = false;
    signal();
    return paused;
  };
  const older = env.finish({ state: "interrupted", canResume: true });
  await entered;
  await env.finish();
  release([{ ...signed, state: "interrupted", canResume: true }]);
  await older;
  assert.deepEqual(env.host.map(m => m.action), ["check-capture", "adopt"]);
  assert.deepEqual(env.calls(), ["downloads.erase"]);
  assert.equal((await env.send("capture-diagnostics")).actions.length, 0);
});

test("manual browser resume survives a second worker restart and preserves only one import", async t => {
  const session = {};
  const env = setup({ session });
  t.after(env.stop);
  await env.start();
  await env.finish({ state: "interrupted", canResume: true });
  await env.finish({ state: "in_progress" });
  env.stop();
  assert.equal(session.browserImports[21].mode, "link");
  assert.deepEqual(session.browserRecovery, {});
  const next = setup({ session });
  t.after(next.stop);
  await Promise.all([next.finish(), next.finish(), next.finish()]);
  assert.deepEqual(next.host.map(m => m.action), ["adopt"]);
  assert.deepEqual(next.calls(), ["downloads.erase"]);
});

test("a simultaneous fetched attachment is offered once, using the total range size and ignoring private responses", async t => {
  const env = setup({ initial: direct });
  t.after(env.stop);
  await env.bg.context.loadConfig(false);
  env.bg.get("hostConfig.captureFetched = true");
  const headers = [
    { name: "Content-Disposition", value: "attachment; filename=report.zip" },
    { name: "Content-Type", value: "application/zip" },
    { name: "Content-Range", value: "bytes 0-499/2000" },
    { name: "Content-Length", value: "500" },
  ];
  const event = { url: direct.url, method: "GET", tabId: 12, type: "xmlhttprequest", requestId: "a", responseHeaders: headers, statusCode: 206 };
  const fetch = env.bg.context.maybeCaptureAttachment;
  await Promise.all([fetch(event), fetch(event)]);
  assert.equal(env.host.length, 1);
  assert.equal(env.host[0].file_size, 2000);
  await fetch({ ...event, requestId: "b", responseHeaders: [...headers, { name: "Vary", value: "Authorization" }] });
  await fetch({ ...event, requestId: "c", responseHeaders: [{ name: "Content-Disposition", value: "inline; filename=attachment.zip" }, ...headers.slice(1)] });
  assert.equal(env.host.length, 1);
});

test("requests without a privacy flag keep a private tab's POST redirects out of normal downloads", async t => {
  for (const incognito of [true, false]) {
    const env = setup({ initial: { ...direct, referrer: "", incognito } });
    t.after(env.stop);
    env.state.privateTab = 17;
    const origin = "https://site.example/export?secret=value";
    const step = "https://site.example/location";
    const redirect = env.bg.listeners["webRequest.onBeforeRedirect"][0];
    env.bg.listeners["webRequest.onBeforeRequest"][0]({ tabId: 17, method: "POST", url: origin });
    redirect({ tabId: 17, method: "POST", url: origin, redirectUrl: step });
    redirect({ tabId: 17, method: "GET", url: step, redirectUrl: direct.url });
    assert.equal(await env.start(), !incognito);
    assert.equal(env.host[0].action, incognito ? "check-capture" : "download");
    if (incognito) {
      await env.finish();
      assert.ok(env.host[1].private);
      assert.equal((await env.send("capture-diagnostics")).recent.length, 0);
    }
  }
});
