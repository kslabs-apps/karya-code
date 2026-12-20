// A browser for tests: no window, a profile and a home folder of its own, spoken to over its debugging pipe. Only
// with the path of one in KARYA_TEST_CHROME (Chrome for Testing); never the person's Chrome.
import { spawn } from "node:child_process";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";

export const CHROME = process.env.KARYA_TEST_CHROME;
if (CHROME?.startsWith("/Applications/")) throw new Error("not the person's own Chrome");

/** `hosts`: host manifests by name, for this profile alone. */
export async function browser(hosts = {}) {
  const home = mkdtempSync("/tmp/kb-chrome-"); // short, for the program's socket
  const profile = join(home, "profile");
  mkdirSync(join(profile, "NativeMessagingHosts"), { recursive: true });
  for (const [name, manifest] of Object.entries(hosts)) writeFileSync(join(profile, "NativeMessagingHosts", `${name}.json`), JSON.stringify(manifest));
  const flags = ["--headless=new", "--use-mock-keychain", "--password-store=basic", "--disable-breakpad", "--disable-background-networking", "--disable-component-update", "--disable-sync", "--mute-audio", "--lang=en", "--no-first-run", "--no-default-browser-check"];
  const child = spawn(CHROME, [...flags, `--user-data-dir=${profile}`, "--remote-debugging-pipe", "--enable-unsafe-extension-debugging", "about:blank"], {
    env: { HOME: home, CFFIXED_USER_HOME: home, PATH: "/usr/bin:/bin", TMPDIR: home }, stdio: ["ignore", "ignore", "ignore", "pipe", "pipe"],
  });
  const waiting = new Map();
  const heard = [];
  let [text, last] = ["", 0];
  child.stdio[3].on("error", () => {});
  child.stdio[4].setEncoding("utf8").on("data", (d) => {
    text += d;
    for (let end = text.indexOf("\0"); end >= 0; end = text.indexOf("\0")) {
      const m = JSON.parse(text.slice(0, end));
      text = text.slice(end + 1);
      if (m.id) waiting.get(m.id)?.(m);
      else heard.push(m);
    }
  });
  child.on("exit", () => waiting.forEach((f) => f({ error: { message: "the browser ended" } })));
  const send = (method, params = {}, sessionId) =>
    new Promise((resolve, reject) => {
      const id = ++last;
      waiting.set(id, (m) => (waiting.delete(id), m.error ? reject(new Error(`${method}: ${m.error.message}`)) : resolve(m.result)));
      child.stdio[3].write(`${JSON.stringify({ id, method, params, sessionId })}\0`);
    });
  /** Runs code in a target, in its own world. */
  const attach = async (targetId) => {
    const { sessionId } = await send("Target.attachToTarget", { targetId, flatten: true });
    const run = async (expression, more = {}) => {
      const { result, exceptionDetails } = await send("Runtime.evaluate", { expression, returnByValue: true, awaitPromise: true, ...more }, sessionId);
      if (exceptionDetails) throw new Error(exceptionDetails.exception?.description ?? exceptionDetails.text);
      return result.value;
    };
    return { targetId, sessionId, run, send: (method, params) => send(method, params, sessionId) };
  };
  return {
    home, heard, send, attach,
    open: async (url) => attach((await send("Target.createTarget", { url })).targetId),
    targets: async () => (await send("Target.getTargets", { filter: [{}] })).targetInfos,
    async close() {
      if (child.exitCode === null && child.signalCode === null) {
        const ended = new Promise((r) => child.once("exit", r));
        child.kill("SIGKILL");
        await ended;
      }
      rmSync(home, { recursive: true, force: true, maxRetries: 20, retryDelay: 100 });
    },
  };
}
