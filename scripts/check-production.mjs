// Proves that a production program holds nothing of the DEV variant: no self-test, no test provider,
// not the DEV name or identity. With --dev it proves the opposite of a DEV build, so the words this
// looks for are known to be right; the command (`karya`) has no self-test, so for it --dev-command. A Windows program must also not need the Visual C++ runtime, which
// a clean Windows does not have.
//
//   node scripts/check-production.mjs [--dev | --dev-command] <program>
import { readFileSync } from "node:fs";
import { pathToFileURL } from "node:url";

export const DEV_WORDS = ["KS_SELFTEST", "KS_CODE_SELFTEST", "This is a test answer", "Test Wide", "Karya Code DEV", "com.ks.code.dev"];
/** Those of the self-test, which only the app has. */
export const SELFTEST_WORDS = DEV_WORDS.slice(0, 2);
/** In every build: a file without it is not this program. */
const ALWAYS = "com.ks.code";

/** The DEV words in a program's bytes, whether it is Karya Code at all, and whether it needs the runtime. */
export function look(bytes) {
  return { dev: DEV_WORDS.filter((w) => bytes.includes(w)), ours: bytes.includes(ALWAYS), runtime: /vcruntime\d+\.dll/i.test(bytes.toString("latin1")) };
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) {
  const args = process.argv.slice(2);
  const command = args[0] === "--dev-command";
  const wantDev = command || args[0] === "--dev";
  const file = args[wantDev ? 1 : 0];
  if (!file) {
    console.error("usage: node scripts/check-production.mjs [--dev | --dev-command] <program>");
    process.exit(2);
  }
  const { dev, ours, runtime } = look(readFileSync(file));
  const missing = DEV_WORDS.filter((w) => !dev.includes(w) && !(command && SELFTEST_WORDS.includes(w)));
  if (!ours) console.error(`::error::${file} is not Karya Code`);
  else if (runtime) console.error(`::error::${file} needs the Visual C++ runtime (.cargo/config.toml compiles it in)`);
  else if (wantDev && missing.length) console.error(`::error::not in the DEV program: ${missing.join(", ")}`);
  else if (!wantDev && dev.length) console.error(`::error::in the production program: ${dev.join(", ")}`);
  else {
    console.log(wantDev ? "a DEV program, with all its parts" : "a production program, with nothing of the DEV variant");
    process.exit(0);
  }
  process.exit(1);
}
