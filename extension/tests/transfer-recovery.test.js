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
  const state = { item: initial, response: "ok", allowed: true, receipt };
  const host = [];
  const reports = [];
  let connections = 0;
  const bg = loadBackground({ api: {
    "runtime.getManifest": () => ({ version: "1.9.3" }),
    "runtime.sendNativeMessage": async (_, msg) => {
      if (msg.action === "config") return { status: "ok", extension_build: 12 };
      host.push(plain(msg));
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
      if (state.searchOffline) throw new Error("Temporary browser error");
      return state.item?.id === id ? [state.item] : [];
    },
    "storage.local.get": async () => ({ browserSites, enabled: true }),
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
      assert.doesNotMatch(bg.get("JSON.stringify([...formRoutes])"), /sensitive|secret/);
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
  const env = setup({ initial: completed(direct) });
  t.after(env.stop);
  assert.equal(await env.bg.context.offer(direct), true);
  assert.deepEqual(env.calls(), ["downloads.cancel"]);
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
