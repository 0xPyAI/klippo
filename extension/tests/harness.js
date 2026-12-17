// Loads background.js in a Node VM with a fake extension API, for the tests.
// Run all tests with: node --test extension/tests/
"use strict";
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const EXTENSION = path.join(__dirname, "..");

/** An extension API in which every name exists: calls are recorded, listeners kept. */
function fakeApi(overrides, calls) {
  const listeners = {};
  const make = (route) =>
    new Proxy(function () {}, {
      get(_target, prop) {
        if (typeof prop === "symbol" || prop === "then") return undefined;
        const name = route ? `${route}.${prop}` : prop;
        if (Object.prototype.hasOwnProperty.call(overrides, name)) return overrides[name];
        if (prop === "addListener") return (fn) => (listeners[route] ||= []).push(fn);
        return make(name);
      },
      apply(_target, _this, args) {
        calls.push({ name: route, args, time: Date.now() });
        return Promise.resolve(undefined);
      },
    });
  return { api: make(""), listeners };
}

/**
 * Runs chromium/background.js. `options.fetch` answers the script's network
 * requests; `options.api` replaces single API functions ("tabs.get": ...).
 */
function loadBackground(options = {}) {
  const calls = [];
  const overrides = {
    "storage.session.get": async () => ({}),
    "storage.session.set": async () => {},
    "storage.local.get": async () => ({}),
    "tabs.get": async (id) => ({ id, incognito: false, url: "https://example.com/watch", title: "Example video" }),
    ...options.api,
  };
  const { api, listeners } = fakeApi(overrides, calls);
  const context = vm.createContext({
    chrome: api,
    console,
    setTimeout,
    clearTimeout,
    setInterval,
    clearInterval,
    URL,
    URLSearchParams,
    TextDecoder,
    TextEncoder,
    AbortController,
    atob,
    btoa,
    fetch: options.fetch || (async () => Promise.reject(new Error("no network in the tests"))),
    navigator: { userAgent: "klippo-test" },
  });
  // KLIPPO_BACKGROUND=<file> runs the tests on another copy (for example an older version).
  const file = options.file || process.env.KLIPPO_BACKGROUND || path.join(EXTENSION, "chromium", "background.js");
  // The service worker loads media_head.js with importScripts.
  context.importScripts = (...names) => {
    for (const name of names) {
      const script = path.join(path.dirname(file), name);
      vm.runInContext(fs.readFileSync(script, "utf8"), context, { filename: script });
    }
  };
  vm.runInContext(fs.readFileSync(file, "utf8"), context, { filename: file });
  return {
    context,
    /** The value of a top-level name of the script (also `const` and `let`). */
    get: (expr) => vm.runInContext(expr, context),
    calls,
    listeners,
    /** The lists sent to the page of a tab. */
    sent: (tabId) => calls.filter((c) => c.name === "tabs.sendMessage" && c.args[0] === tabId && c.args[1].type === "klippo-media"),
  };
}

/** A value from the VM as plain data (objects of the VM have other prototypes). */
const plain = (value) => JSON.parse(JSON.stringify(value));
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

module.exports = { EXTENSION, loadBackground, plain, sleep };
