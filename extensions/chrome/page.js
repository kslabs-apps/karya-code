// What runs in the page, in Chrome's separate world for extensions. Each function is sent there by its text
// (`chrome.scripting.executeScript`), so it uses nothing from outside itself.

export const BAR = "karya-code-bar";

/**
 * The visible page as a list of parts, and what is needed to see whether it is for the person. It never gives
 * what a field contains, only whether there is something.
 *
 * `most`: signs of text. `first`: gives links, buttons and fields numbers from there on, and keeps them for `act`.
 * `target`: the number of one that `act` is wanted for; its part is marked, if it is still to be seen.
 */
export function look({ most, bar, first, target }) {
  const silent = new Set(["SCRIPT", "STYLE", "NOSCRIPT", "TEMPLATE", "SVG", "CANVAS", "VIDEO", "AUDIO", "OBJECT", "EMBED", "HEAD"]);
  const inline = new Set(["A", "ABBR", "B", "BDI", "BDO", "BUTTON", "CITE", "CODE", "DEL", "DFN", "EM", "FONT", "I", "INS", "KBD", "LABEL", "MARK", "Q", "S", "SAMP", "SLOT", "SMALL", "SPAN", "STRONG", "SUB", "SUP", "TD", "TH", "TIME", "U", "VAR", "WBR"]);
  const kinds = { button: "button", link: "link", tab: "button", menuitem: "button", heading: "heading" };
  const buttons = new Set(["submit", "button", "reset", "image"]);
  const parts = [];
  const frames = [];
  let [signs, nodes, cut] = [0, 0, false];
  const text = (t, plain = false) => {
    signs += t.length;
    if (signs > most) cut = true;
    else parts.push({ as: "text", text: t, plain });
  };
  const kept = first ? (globalThis.karyaTargets = new Map()) : globalThis.karyaTargets;
  const wanted = target && kept?.get(target);
  /** What `click` and `fill` need to know of an element. */
  const about = (e) => {
    if (e === wanted) return { wanted: true };
    if (!first || kept.size >= 2_000) return {};
    kept.set(first + kept.size, e);
    return { number: first + kept.size - 1 };
  };
  const short = (t) => (t ?? "").replace(/\s+/g, " ").trim().slice(0, 200);
  const seen = (e, opacityProperty) => e.checkVisibility({ visibilityProperty: true, opacityProperty });

  /** What is seen of it, and beside it what it calls itself, when that is something else. */
  function nameOf(e) {
    const [said, own] = [short(e.innerText), short(e.getAttribute("aria-label") || e.getAttribute("title") || e.querySelector("img[alt]")?.alt)];
    return said && own && !said.toLowerCase().includes(own.toLowerCase()) ? short(`${said} (${own})`) : said || own;
  }
  /** Where a click goes, when it is known. */
  function leads(e) {
    const form = e.type === "submit" || e.type === "image" ? e.form : null;
    const to = form ? (e.hasAttribute("formaction") ? e.formAction : form.action) : e.href;
    return { to: to === undefined ? null : String(to), file: e.hasAttribute("download"), disabled: Boolean(e.disabled) || e.getAttribute("aria-disabled") === "true" };
  }

  function field(e, tag, faint) {
    const type = tag === "INPUT" ? e.type : tag.toLowerCase();
    if (tag === "INPUT" && buttons.has(type)) return faint || parts.push({ as: "open", kind: "button", name: short(e.value || e.getAttribute("aria-label") || e.alt || type), ...leads(e), ...about(e) }, { as: "text", text: short(e.value || e.alt || type) }, { as: "close" });
    const label = short([...(e.labels ?? [])].map((l) => l.textContent).join(" "));
    const names = [label, e.getAttribute("aria-label"), e.getAttribute("placeholder"), e.getAttribute("title"), e.getAttribute("name"), e.id].map(short).filter(Boolean);
    const filled = type === "checkbox" || type === "radio" ? e.checked : Boolean(tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT" ? e.value : e.textContent.trim());
    parts.push({ as: "field", type, autocomplete: e.getAttribute("autocomplete") ?? "", names, filled, faint, ...(faint ? {} : { disabled: Boolean(e.disabled || e.readOnly), ...about(e) }) });
  }

  /** `faint`: too transparent to be seen. Its words are left out, but not its fields: one for a code often lies so over drawn digits. */
  function walk(node, plain, depth, faint) {
    if (cut) return;
    if (++nodes > 200_000 || depth > 500) return void (cut = true);
    if (node.nodeType === 3) return void (faint || text(plain ? node.data : node.data.replace(/\s+/g, " "), plain));
    if (node.nodeType !== 1 || node.id === bar) return;
    const tag = node.tagName.toUpperCase();
    if (silent.has(tag)) return;
    // An element without a box of its own may have children with one.
    if (!seen(node, false)) {
      if (getComputedStyle(node).display !== "contents") return;
    } else faint ||= !seen(node, true);
    if (tag === "BR") return void parts.push({ as: "line" });
    if (tag === "IFRAME" || tag === "FRAME") {
      const { width, height } = node.getBoundingClientRect();
      if (width > 2 && height > 2) frames.push(node.src);
      return;
    }
    const role = node.getAttribute("role");
    const editable = node.getAttribute("contenteditable");
    if (["INPUT", "TEXTAREA", "SELECT"].includes(tag) || role === "textbox" || (editable !== null && editable !== "false")) return void field(node, tag, faint);
    if (tag === "IMG") return void (node.alt && !faint && parts.push({ as: "open", kind: "image" }, { as: "text", text: short(node.alt) }, { as: "close" }));

    let kind = kinds[role] ?? (tag === "A" && node.getAttribute("href") !== null ? "link" : tag === "BUTTON" ? "button" : /^H[1-6]$/.test(tag) ? "heading" : null);
    const block = !inline.has(tag);
    if (block) parts.push({ as: "line" });
    if (faint) kind = null;
    if (kind) parts.push({ as: "open", kind, ...(kind !== "heading" && { name: nameOf(node), ...leads(node), ...about(node) }) });
    // A button that is only a picture.
    if (kind && !short(node.innerText)) text(short(node.getAttribute("aria-label")));
    // A closed part of the page is open to extensions: a password field in it has to be found.
    const shadow = globalThis.chrome?.dom?.openOrClosedShadowRoot?.(node) ?? node.shadowRoot;
    const put = tag === "SLOT" ? node.assignedNodes() : [];
    for (const child of put.length ? put : (shadow ?? node).childNodes) walk(child, plain || tag === "PRE", depth + 1, faint);
    if (kind) parts.push({ as: "close" });
    if (block) parts.push({ as: "line" });
    else if (tag === "TD" || tag === "TH") parts.push({ as: "text", text: " " });
  }

  if (document.body) walk(document.body, false, 0, false);
  const solved = [...document.querySelectorAll("[name=g-recaptcha-response],[name=h-captcha-response],[name=cf-turnstile-response]")].some((e) => e.value);
  return { url: location.href, parts, frames, solved, cut };
}

/** Clicks on what `look` gave this number, or fills it with `text`. Null when it was done. */
export function act(number, text) {
  const e = globalThis.karyaTargets?.get(number);
  if (!e?.isConnected) return "gone";
  e.scrollIntoView({ block: "center" });
  if (text === null) return e.click(), null;
  e.focus();
  if (e.tagName === "SELECT") {
    const option = [...e.options].find((o) => o.text.trim() === text.trim() && !o.disabled);
    if (!option) return "not_taken";
    option.selected = true;
  } else if (e.tagName === "INPUT" || e.tagName === "TEXTAREA") {
    e.value = text;
    if (e.value !== text) return "not_taken";
  } else {
    // An editor of the page's own hears this as typing.
    getSelection().selectAllChildren(e);
    document.execCommand(text ? "insertText" : "delete", false, text);
    const bare = (t) => t.replace(/\s+/g, "");
    return bare(e.textContent) === bare(text) ? null : "not_taken";
  }
  for (const type of ["input", "change"]) e.dispatchEvent(new Event(type, { bubbles: true }));
  return null;
}

/**
 * Shows the bar with these words, or takes it away without any. The page cannot see into it; it can take it away,
 * and then it is back with the next page or call.
 */
export function bar(id, words) {
  document.getElementById(id)?.remove();
  if (!words) return;
  const host = document.createElement("div");
  host.id = id;
  // `important`, so that the page's own rules do not hide it.
  const set = (e, style) => Object.entries(style).forEach(([name, value]) => e.style.setProperty(name, value, "important"));
  set(host, {
    all: "initial", position: "fixed", inset: "auto 16px 16px auto", display: "flex", "align-items": "center", gap: "12px", "max-width": "min(480px, calc(100vw - 32px))", "box-sizing": "border-box",
    padding: "8px 8px 8px 16px", "border-radius": "8px", background: "#1f2328", color: "#ffffff", font: "14px/20px system-ui, sans-serif", "z-index": "2147483647",
  });
  const root = host.attachShadow({ mode: "closed" });
  const said = document.createElement("span");
  said.textContent = words.text;
  said.setAttribute("role", "status");
  const stop = document.createElement("button");
  stop.textContent = words.stop;
  set(stop, { padding: "8px 16px", border: "0", "border-radius": "4px", background: "#ffffff", color: "#1f2328", font: "inherit", "font-weight": "600", cursor: "pointer" });
  // A click that the page makes itself does not count.
  stop.addEventListener("click", (e) => e.isTrusted && chrome.runtime.sendMessage({ type: "stop" }).catch(() => {}));
  root.append(said, stop);
  // Above everything else of the page. While a dialog holds the page, only what is in it can be clicked.
  ([...document.querySelectorAll("dialog:modal")].at(-1) ?? document.documentElement).append(host);
  host.popover = "manual";
  host.showPopover();
}
