// A browser for tests: no window, a profile and a home folder of its own, spoken to over its debugging pipe. Only
// with the path of one in KARYA_TEST_CHROME (Chrome for Testing); never the person's Chrome.
import { execFileSync, spawn } from "node:child_process";
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { createInterface } from "node:readline";
import { fileURLToPath } from "node:url";
import { pack } from "../../../scripts/pack-extension.mjs";

export const CHROME = process.env.KARYA_TEST_CHROME;
if (CHROME?.startsWith("/Applications/")) throw new Error("not the person's own Chrome");

const FLAGS = ["--headless=new", "--use-mock-keychain", "--password-store=basic", "--disable-breakpad", "--disable-background-networking", "--disable-component-update", "--disable-sync", "--mute-audio", "--lang=en", "--no-first-run", "--no-default-browser-check"];

const built = (name) => fileURLToPath(new URL(`../../../target/debug/${name}`, import.meta.url));
const program = built("karya-browser");
const example = built("examples/app");
/** Only a DEV program believes an app that was signed without a certificate, as the one of these tests. */
const notHere = process.platform === "win32" || ![program, example].every((f) => existsSync(f) && readFileSync(f).includes(Buffer.from("com.ks.code.dev"))) ? "not here: cargo build -p ks-code-browser --bins --examples --features dev" : false;

/** A copy that is signed as `name`, without a certificate. The app and the program believe only each other. */
export function signed(from, to, name = "com.ks.code.dev.browser") {
  copyFileSync(from, to);
  execFileSync("/usr/bin/codesign", ["--force", "--sign", "-", "-i", name, to], { stdio: "ignore" });
  return to;
}

/** Karya Code's window after the person's yes (`examples/app.rs`), signed as the app. `approve` gives "yes" or why not. */
export function app(home, name = "com.ks.code.dev") {
  const copy = signed(example, join(home, `app-${name}`), name);
  const child = spawn(copy, [], { env: { HOME: home }, stdio: ["pipe", "pipe", "inherit"] });
  const lines = createInterface({ input: child.stdout })[Symbol.asyncIterator]();
  return {
    kill: () => child.kill("SIGKILL"),
    async approve(answer, tool, args) {
      child.stdin.write(`${JSON.stringify({ answer, tool, arguments: args })}\n`);
      return (await lines.next()).value;
    },
  };
}
/** This computer. KARYA_TEST_PLACE may name a module for another one, with the same and `start` in place of `browser`. */
const here = {
  dev: true,
  app,
  program,
  notHere,
  skip: !CHROME ? "no test browser" : notHere,
  /** The packed extension where the browser can load it. */
  extension(home) {
    pack(join(home, "extension"), true);
    return join(home, "extension");
  },
  karya: (home, answer = "one") => spawn(program, ["--mcp", "--answer", answer], { env: { HOME: home }, stdio: ["pipe", "pipe", "inherit"] }),
  /** Whether the program left something behind. */
  left: (home) => ["host.json", "host.sock"].some((f) => existsSync(join(home, "Library/Application Support/com.ks.code.dev/browser", f))),
};
export const place = process.env.KARYA_TEST_PLACE ? (await import(process.env.KARYA_TEST_PLACE)).default : here;

/** `hosts`: host manifests by name, for this profile alone. */
export async function browser(hosts = {}, port = 0) {
  if (place.start) return spoken(await place.start(FLAGS, hosts, port), place.home, place.clean);
  const home = mkdtempSync("/tmp/kb-chrome-"); // short, for the program's socket
  const profile = join(home, "profile");
  mkdirSync(join(profile, "NativeMessagingHosts"), { recursive: true });
  // A copy: macOS asks the person before this browser may start a program in their Downloads or Documents folder.
  const copy = signed(place.program, join(home, "karya-browser"));
  for (const [name, manifest] of Object.entries(hosts)) writeFileSync(join(profile, "NativeMessagingHosts", `${name}.json`), JSON.stringify({ ...manifest, path: copy }));
  const child = spawn(CHROME, [...FLAGS, `--user-data-dir=${profile}`, "--remote-debugging-pipe", "--enable-unsafe-extension-debugging", "about:blank"], {
    env: { HOME: home, CFFIXED_USER_HOME: home, PATH: "/usr/bin:/bin", TMPDIR: home }, stdio: ["ignore", "ignore", "ignore", "pipe", "pipe"],
  });
  return spoken([child, child.stdio[3], child.stdio[4]], home, () => rmSync(home, { recursive: true, force: true, maxRetries: 20, retryDelay: 100 }));
}

/** A browser that is started: what is written to it, and what it says. */
function spoken([child, to, from], home, clean) {
  const waiting = new Map();
  const heard = [];
  let [text, last] = ["", 0];
  to.on("error", () => {});
  from.setEncoding("utf8").on("data", (d) => {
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
      to.write(`${JSON.stringify({ id, method, params, sessionId })}\0`);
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
        if (place.start) to.end();
        else child.kill("SIGKILL");
        await ended;
      }
      await clean();
    },
  };
}
