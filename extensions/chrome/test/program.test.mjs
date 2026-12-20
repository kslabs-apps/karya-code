// The worker and the real program together, with a stand-in for Chrome between them. Only where the program has
// been built (`cargo build -p ks-code-browser`) and on macOS: on Windows it would use the person's own folder.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, rmSync } from "node:fs";
import { createInterface } from "node:readline";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { look } from "../page.js";
import rules from "../rules.js";
import { serve } from "../session.js";
import cases from "./cases.json" with { type: "json" };

const program = fileURLToPath(new URL("../../../target/debug/karya-browser", import.meta.url));
const DEV = JSON.parse(readFileSync(new URL("../dev.json", import.meta.url), "utf8"));
// A test of the DEV variant leaves the DEV program here, which knows only its own extension.
const extension = existsSync(program) && readFileSync(program).includes(DEV.id) ? DEV.id : cases.extension_id;
const skip = process.platform === "win32" || !existsSync(program) ? "the program is not built here" : false;

test("a page goes from the worker through the program to the model's side", { skip, timeout: 20_000 }, async () => {
  const home = mkdtempSync("/tmp/kb-node-"); // a socket's path must be short
  const run = (arg) => spawn(program, [arg], { env: { HOME: home }, stdio: ["pipe", "pipe", "inherit"] });
  const on = {};
  const listen = (name) => ({ addListener: (f) => (on[name] = f) });
  const tab = { id: 1, url: "https://a.example/", title: "A page", windowId: 1, groupId: -1 };
  let host;
  const nothing = async () => {};
  const chrome = {
    action: { onClicked: listen("click"), setBadgeText: nothing, setTitle: nothing },
    i18n: { getMessage: (k) => k },
    tabs: { onRemoved: listen("removed"), onUpdated: listen("updated"), get: async () => tab, group: async () => 5, ungroup: nothing },
    tabGroups: { update: nothing },
    scripting: { executeScript: async ({ func }) => [{ frameId: 0, result: func === look ? { url: tab.url, parts: [{ as: "text", text: "नमस्ते" }], frames: [], solved: false, cut: false } : null }] },
    permissions: { onRemoved: listen("taken"), request: async () => true },
    runtime: {
      onMessage: listen("message"),
      // Chrome's side of Native Messaging.
      connectNative() {
        host = run(`chrome-extension://${extension}/`);
        let got = Buffer.alloc(0);
        const port = { onMessage: { addListener: (f) => (port.hear = f) }, onDisconnect: { addListener: (f) => host.on("exit", f) }, disconnect: () => host.stdin.end() };
        port.postMessage = (m) => {
          const body = Buffer.from(JSON.stringify(m));
          const size = Buffer.alloc(4);
          size.writeUInt32LE(body.length);
          host.stdin.write(Buffer.concat([size, body]));
        };
        host.stdout.on("data", (d) => {
          got = Buffer.concat([got, d]);
          while (got.length >= 4 && got.length >= 4 + got.readUInt32LE(0)) {
            const end = 4 + got.readUInt32LE(0);
            port.hear(JSON.parse(got.subarray(4, end)));
            got = got.subarray(end);
          }
        });
        return port;
      },
    },
  };
  const karya = run("--mcp");
  try {
    const lines = createInterface({ input: karya.stdout })[Symbol.asyncIterator]();
    const call = async (name, args = {}) => {
      karya.stdin.write(`${JSON.stringify({ jsonrpc: "2.0", id: 1, method: "tools/call", params: { name, arguments: args } })}\n`);
      return JSON.parse((await lines.next()).value).result.content[0].text;
    };
    serve(chrome, rules, () => {}); // no real timer, which would keep the test running
    assert.match(await call("tabs"), /click the Karya Code icon/);
    await on.click(tab);
    while (!(await call("tabs")).includes("A page"));
    assert.match(await call("read", { tab: 1, site: "https://a.example" }), /\n\nनमस्ते$/);
    tab.url = "https://accounts.google.com/";
    on.updated(1, {}, tab);
    while (!(await call("read", { tab: 1, site: "https://a.example" })).includes("signs in there"));
    const ended = new Promise((r) => host.on("exit", r));
    await on.click(tab);
    assert.equal(await ended, 0);
    assert.match(await call("tabs"), /click the Karya Code icon/);
  } finally {
    karya.kill();
    host?.kill();
    rmSync(home, { recursive: true, force: true });
  }
});
