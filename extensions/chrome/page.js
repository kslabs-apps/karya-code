// What runs in the page, in Chrome's separate world for extensions. Each function is sent there by its text
// (`chrome.scripting.executeScript`), so it uses nothing from outside itself.

export const BAR = "karya-code-bar";

/**
 * The visible page as a list of parts, and what is needed to see whether it is for the person. It never gives
 * what a field contains, only whether there is something. In a frame it gives the fields and frames alone.
 *
 * `most`: signs of text. `first`: gives links, buttons and fields numbers from there on, and keeps them for later.
 * `target`: the number of one that is to be clicked or filled; its part is marked, if it is still to be seen.
 * `inner`: only frames answer, and the page itself gives null.
 * `go`: clicks it, or fills it with `text`, if it still is what `is` says and `until` is not over. "done", or why not.
 */
export function look({ most, first, target, go, inner: framesOnly }) {
  if (framesOnly && globalThis.top === globalThis.self) return null;
  // The head of a page is looked at as any part: a page can show it, and a field in it.
  const silent = new Set(["SCRIPT", "STYLE", "NOSCRIPT", "TEMPLATE", "CANVAS", "VIDEO", "AUDIO"]);
  const mute = new Set(["SVG", "OBJECT"]); // no words, but there may be fields in them
  const inline = new Set(["A", "ABBR", "B", "BDI", "BDO", "BUTTON", "CITE", "CODE", "DEL", "DFN", "EM", "FONT", "I", "INS", "KBD", "LABEL", "MARK", "Q", "S", "SAMP", "SLOT", "SMALL", "SPAN", "STRONG", "SUB", "SUP", "TD", "TH", "TIME", "U", "VAR", "WBR"]);
  const kinds = { button: "button", link: "link", tab: "button", menuitem: "button", heading: "heading" };
  const buttons = new Set(["submit", "button", "reset", "image"]);
  const rows = new Set(["LI", "TR", "ARTICLE", "row", "listitem", "option", "article"]);

  // Fields of a form can be named like the form's own properties and then hide them: `<input name=childNodes>`. The
  // same holds for the document. So these two are asked through what they inherit, for everything.
  const inherited = (e, name) => {
    for (let p = Object.getPrototypeOf(e); p; p = Object.getPrototypeOf(p)) {
      const own = Object.getOwnPropertyDescriptor(p, name);
      if (own) return own.get ? own.get.call(e) : typeof own.value === "function" ? own.value.bind(e) : own.value;
    }
    return e[name];
  };
  const ours = (e) => (e === document || (globalThis.HTMLFormElement && e instanceof HTMLFormElement) ? new Proxy(e, { get: (t, name) => inherited(t, name) }) : e);
  const doc = ours(document);
  const typeOf = (node) => ours(node).nodeType;
  const tagOf = (e) => ours(e).tagName.toUpperCase();
  const get = (e, name) => ours(e).getAttribute(name);
  const short = (t, most = 200) => (t ?? "").replace(/\s+/g, " ").trim().slice(0, most).toWellFormed();
  // Also one that only a style makes editable (`-webkit-user-modify`), which its children inherit: the outermost one.
  const styled = (e) => e?.nodeType === 1 && /^read-write/.test(getComputedStyle(e).webkitUserModify ?? "");
  const isEditor = (e) => get(e, "role") === "textbox" || ![null, "false"].includes(get(e, "contenteditable")) || (e === doc.documentElement && doc.designMode === "on") || (styled(e) && !styled(ours(e).parentElement));
  const isField = (e, tag) => ["INPUT", "TEXTAREA", "SELECT"].includes(tag) || isEditor(e);
  const kindOf = (e, tag) => {
    const said = kinds[get(e, "role")];
    if (said && said !== "heading") return said;
    return tag === "A" && get(e, "href") !== null ? "link" : tag === "BUTTON" ? "button" : (said ?? (/^H[1-6]$/.test(tag) ? "heading" : null));
  };
  // Chrome takes only elements of HTML here.
  const inside = (e) => (/svg|MathML/i.test(ours(e).namespaceURI ?? "") ? null : globalThis.chrome?.dom?.openOrClosedShadowRoot?.(e) ?? ours(e).shadowRoot);
  // A closed part of the page is open to extensions: a password field in it has to be found.
  const childrenOf = (e, tag) => {
    const put = tag === "SLOT" ? e.assignedNodes() : [];
    return put.length ? put : ours(inside(e) ?? e).childNodes;
  };

  /**
   * How an element is seen, after what holds it: null when not at all. `faint`: nobody sees it or what is in it, but
   * its fields count, since one for a code often lies so over drawn digits. `off`: its own words are not seen.
   * `unseen`: neither it nor its fields are, but there may be something in it that is.
   */
  function stateOf(e, was) {
    const visible = (opacityProperty) => ours(e).checkVisibility({ opacityProperty });
    const style = getComputedStyle(e);
    const unseen = ["hidden", "collapse"].includes(style.visibility);
    // An element without a box of its own may have children with one.
    if (!visible(false)) return style.display === "contents" ? { ...was, unseen } : null;
    const box = ours(e).getBoundingClientRect();
    const round = /^inset\(([^)]*?)( round .*)?\)$/.exec(style.clipPath ?? "")?.[1].split(" ").map((s) => (s.endsWith("%") ? parseFloat(s) : 0));
    const [top, right = top, bottom = top, left = right] = round ?? [0];
    const old = /^rect\(([^)]*)\)$/.exec(style.clip ?? "")?.[1].split(/,\s*|\s+/).map(parseFloat);
    const nothing =
      top + bottom >= 100 || right + left >= 100 || /^circle\(0(px|%)?[ )]/.test(style.clipPath ?? "") ||
      (old && ["absolute", "fixed"].includes(style.position) && (old[2] - old[0] <= 1 || old[1] - old[3] <= 1)) ||
      (!["BODY", "HTML"].includes(tagOf(e)) && ((style.overflowX !== "visible" && box.width <= 1) || (style.overflowY !== "visible" && box.height <= 1)) && style.overflowX !== undefined && style.display !== "inline") ||
      (ours(e).offsetWidth > 0 && ours(e).offsetHeight > 0 && (box.width === 0 || box.height === 0));
    // Where nobody can scroll to. What was scrolled away in a part of the page is not gone.
    const away = box.bottom + was.down <= 0 || (style.direction !== "rtl" && box.right + was.over <= 0);
    // How far the page itself was scrolled is known from the start.
    const own = style.position === "fixed" || e === doc.scrollingElement ? {} : ours(e);
    return {
      unseen, faint: was.faint || !visible(true) || Boolean(nothing), off: away || parseFloat(style.fontSize) === 0 || parseFloat(style.textIndent) < -900,
      over: was.over + (own.scrollLeft || 0), down: was.down + (own.scrollTop || 0),
    };
  }
  const start = { unseen: false, faint: false, off: false, over: 0, down: 0 };

  /**
   * Without a text that holds numbers and nothing else, as a clock or a counter that runs by itself. Others stay as
   * they are: "Mail 12" is not "Mail 13".
   */
  const steady = (t) => (/\d/.test(t) && !/\p{L}/u.test(t.replace(/(?<=\d)[tz]|(?<!\p{L})[ap]\.?m(?!\p{L})\.?/giu, "")) ? " " : t);

  /**
   * The words of an element as they are seen, and those that only a reading aid finds. Never from a field. `instead`:
   * a text that takes the place of something in it, or null. `still`, `stillAside`: the same with `steady` texts.
   */
  function wordsOf(root, instead) {
    let [said, aside, still, stillAside, nodes] = ["", "", "", "", 0];
    const add = (t, s, same = steady(t)) => void (s.unseen || (s.faint || s.off ? ((aside += t), (stillAside += same)) : ((said += t), (still += same))));
    const walk = (node, s) => {
      if (++nodes > 5_000 || said.length + aside.length > 2_000) return;
      if (typeOf(node) === 3) return add(instead ? node.data.replace(/[\u0001\u0002]/g, "") : node.data, s);
      if (typeOf(node) !== 1) return;
      const tag = tagOf(node);
      const other = node === root ? null : (instead?.(node, tag) ?? null);
      if (other === null && (silent.has(tag) || mute.has(tag) || isField(node, tag))) return;
      const now = stateOf(node, s);
      if (!now) return;
      if (other !== null) return add(other, now, other);
      if (!inline.has(tag) || tag === "TD" || tag === "TH") add(" ", now);
      for (const child of childrenOf(node, tag)) walk(child, now);
      if (!inline.has(tag) || tag === "TD" || tag === "TH") add(" ", now);
    };
    // Where the page is scrolled to does not matter for what is a name.
    walk(root, { ...start, over: 1e7, down: 1e7 });
    return { said: short(said, 2_000), aside: short(aside, 2_000), still: short(still, 2_000), stillAside: short(stillAside, 2_000) };
  }
  /** What a part says beside its own words. What it points to may lie in an editor: that was typed. */
  const typed = (e) => around(e, []).some((x) => isField(x, tagOf(x)));
  const labelled = (e) => (get(e, "aria-labelledby") ?? "").split(/\s+/).filter(Boolean).slice(0, 5).map((id) => ours(ours(e).getRootNode?.() ?? document).querySelector(`#${CSS.escape(id)}`)).filter((l) => l && !typed(l)).map((l) => wordsOf(l).said || wordsOf(l).aside).join(" ");

  /**
   * What is seen of it, and beside it what it calls itself, when that is something else. `all`: every name it has.
   * `still`: the name with `steady` texts.
   */
  function nameOf(e, tag) {
    const words = tag === "INPUT" ? { said: short(e.value, 2_000), aside: "", still: steady(short(e.value, 2_000)), stillAside: "" } : wordsOf(e);
    const { said, aside } = words;
    const more = [get(e, "aria-label"), labelled(e), get(e, "title"), tag === "INPUT" ? e.alt : ours(e).querySelector("img[alt]")?.alt].map((t) => short(t, 2_000));
    const named = (said, aside) => {
      const own = short(more.find(Boolean) || (said ? "" : aside));
      const seen = short(said);
      return (seen && own && !seen.toLowerCase().includes(own.toLowerCase()) ? short(`${seen} (${own})`) : seen || own) || (tag === "INPUT" ? e.type : "");
    };
    return { name: named(said, aside), still: named(words.still, words.stillAside), all: [said, aside, ...more].filter(Boolean) };
  }

  /** All that holds an element, the nearest first. `known`: as the walk came to it; a closed part does not tell that. */
  function around(e, known) {
    const all = new Set([e, ...known]);
    for (let p = e; p; p = ours(p).assignedSlot ?? ours(p).parentNode ?? ours(p).host) if (typeOf(p) === 1) all.add(p);
    return [...all];
  }
  /** Every name and target that a click on it has: the browser takes the nearest link, button or label around it. */
  function leads(e, known) {
    const found = { also: [], to: [], near: [], file: false, disabled: false };
    const from = (x) => {
      const tag = tagOf(x);
      const button = tag === "BUTTON" || (tag === "INPUT" && buttons.has(x.type));
      if (button || kinds[get(x, "role")] || (tag === "A" && get(x, "href") !== null)) found.also.push(...nameOf(x, tag).all);
      if (tag === "A" && get(x, "href") !== null) {
        found.to.push(String(x.href));
        found.file ||= x.hasAttribute("download");
      }
      if (button && (x.type === "submit" || x.type === "image") && x.form) found.to.push(String(x.hasAttribute("formaction") ? x.formAction : ours(x.form).action));
      if (button || x === e) found.disabled ||= Boolean(x.disabled) || get(x, "aria-disabled") === "true";
      // A script may send the form that it stands in.
      if (tag === "FORM") found.near.push(String(ours(x).action));
      if (tag === "LABEL") {
        found.also.push(wordsOf(x).said);
        if (x.control && x.control !== e && ["BUTTON", "INPUT"].includes(tagOf(x.control))) from(x.control);
      }
    };
    around(e, known).forEach(from);
    return { ...found, also: [...new Set(found.also)] };
  }
  function fieldOf(e, tag) {
    const type = tag === "INPUT" ? e.type : tag.toLowerCase();
    const labels = [...(ours(e).labels ?? [ours(e).closest?.("label")])].filter((l) => l && !typed(l)).map((l) => wordsOf(l));
    const label = short(labels.map((l) => l.said || l.aside).join(" "));
    const names = [label, labelled(e), get(e, "aria-label"), get(e, "placeholder"), get(e, "title"), get(e, "name"), e.id].map((t) => short(t)).filter(Boolean);
    const numeric = type === "tel" || type === "number" || ["numeric", "decimal", "tel"].includes(get(e, "inputmode")) || /^(\^?)(\\d|\[0-9\])/.test(get(e, "pattern") ?? "");
    const longest = Number(get(e, "maxlength") ?? NaN);
    return { type, autocomplete: get(e, "autocomplete") ?? "", names, numeric, longest: Number.isFinite(longest) ? longest : null };
  }
  const isButton = (e, tag) => kindOf(e, tag) === "button" || (tag === "INPUT" && buttons.has(e.type));
  const pieces = new Map();
  /**
   * What is in `x` beside `e`: the words with what pictures say, and these with the names of the buttons. Read once
   * for all in it. `still`: all of it with `steady` texts.
   */
  function beside(x, e) {
    if (!pieces.has(x)) {
      const all = [];
      const instead = (n, tag) => {
        // A row may be told apart by its picture alone.
        if (tag === "IMG") return n.alt ? ` ${n.alt.replace(/[\u0001\u0002]/g, "")} ` : null;
        const button = isButton(n, tag);
        if (!button && kindOf(n, tag) !== "link") return null;
        const { name, still } = nameOf(n, tag);
        return `\u0001${all.push({ n, button, text: name, still }) - 1}\u0002`;
      };
      const words = wordsOf(x, instead);
      pieces.set(x, { text: words.said || words.aside, still: words.said ? words.still : words.stillAside, all });
    }
    const { text, still, all } = pieces.get(x);
    const fill = (from, take, key = "text") => short(from.replace(/\u0001(\d*)\u0002?/g, (_, i) => (all[i] && all[i].n !== e && take(all[i]) ? ` ${all[i][key]} ` : " ")), 2_000);
    return { plain: fill(text, (p) => !p.button), whole: fill(text, () => true), stillPlain: fill(still, (p) => !p.button, "still"), still: fill(still, () => true, "still") };
  }
  /**
   * What stands around it. `shown`: the words of its row, or of what holds it and not `others` of its name; those of
   * buttons when there are no others. `whole`: all of it, which has to be the same when it is clicked.
   */
  function placeOf(e, known, others) {
    const holds = around(e, known).slice(1).filter((x) => tagOf(x) !== "BODY" && tagOf(x) !== "HTML");
    const row = holds.find((x) => rows.has(tagOf(x)) || rows.has(get(x, "role")));
    const alone = (x) => !others.some((o) => ours(x).contains?.(o));
    // For one of a kind, a clock or a counter beside it may run: it is neither shown nor compared. Among others of its
    // name the numbers may be all that tells the rows apart.
    const whole = (b) => (others.length ? b.whole : b.still);
    const shown = (b) => (others.length ? b.plain || b.whole : b.stillPlain || b.still);
    if (row && alone(row)) {
      const b = beside(row, e);
      if (b.whole || !others.length) return { shown: shown(b), whole: whole(b) };
    }
    // Buttons alone are no place yet, as a bar of them above an open mail: what they are for stands beside them.
    let [top, bar, between] = [e, "", false];
    for (const x of holds.slice(0, 8)) {
      if (!alone(x)) {
        between = true;
        break;
      }
      const b = beside(x, e);
      if (others.length ? b.plain : b.stillPlain) return { shown: others.length ? b.plain : "", whole: whole(b) };
      bar ||= whole(b);
      top = x;
    }
    if (row) {
      const b = beside(row, e);
      return { shown: shown(b), whole: whole(b) };
    }
    // Directly in the page, or side by side with others of its name in one part: what stands beside it, up to them.
    const near = ["previousSibling", "nextSibling"].map((way) => {
      let x = ours(top)[way];
      for (let i = 0; x && i < 5; i++, x = ours(x)[way]) {
        if (typeOf(x) === 1 && !alone(x)) return "";
        const there = typeOf(x) === 3 ? short(others.length ? x.data : steady(x.data)) : typeOf(x) === 1 ? whole(beside(x, e)) : "";
        if (there) return there;
      }
      return "";
    });
    return { shown: between ? near[0] || near[1] : "", whole: [bar, ...near].join(" | ") };
  }
  /** All that must be the same when it is clicked as when it was read. */
  const isOf = (e, known, place) => {
    const tag = tagOf(e);
    const field = isField(e, tag) && !(tag === "INPUT" && buttons.has(e.type));
    const { to, near, file, also } = leads(e, known);
    return JSON.stringify([field ? fieldOf(e, tag) : nameOf(e, tag).all, also, to, near, file, place]);
  };

  if (go) {
    const { e, known, others } = globalThis.karyaTargets?.get(target) ?? {};
    // The page may have been busy for long: by now nobody waits for it, or the person has stopped it.
    if (Date.now() > go.until) return "slow";
    if (!e || !ours(e).isConnected) return "gone";
    if (isOf(e, known, placeOf(e, known, others).whole) !== go.is) return "changed";
    if (leads(e, known).disabled) return "disabled";
    ours(e).scrollIntoView({ block: "center" });
    // Chrome leaves out what is null.
    if (go.text == null) return ours(e).click(), "done";
    const { text } = go;
    ours(e).focus();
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
      return bare(e.textContent) === bare(text) ? "done" : "not_taken";
    }
    for (const type of ["input", "change"]) e.dispatchEvent(new Event(type, { bubbles: true }));
    return "done";
  }

  const parts = [];
  const frames = [];
  const found = []; // what can have a number: { part, e, known }
  const path = [];
  const frame = globalThis.top !== globalThis.self;
  let [signs, nodes, cut, lost] = [0, 0, false, false];
  const add = (...p) => void (cut || parts.push(...p));
  const text = (t, plain = false) => {
    signs += t.length;
    if (signs > most) cut = true;
    else add({ as: "text", text: t, plain });
  };
  const kept = first ? (globalThis.karyaTargets = new Map()) : globalThis.karyaTargets;
  const wanted = target && kept?.get(target);
  const can = (part, e) => ((!cut || e === wanted?.e) && found.push({ part, e, known: path.toReversed() }), part);

  function field(e, tag, s, held) {
    if (s.unseen) return;
    const hidden = s.faint || s.off;
    if (tag === "INPUT" && buttons.has(e.type)) {
      if (hidden || held) return;
      const { name } = nameOf(e, tag);
      const part = can({ as: "open", kind: "button", name, ...leads(e, path.toReversed()) }, e);
      return cut && e === wanted?.e ? void parts.push(part, { as: "close" }) : add(part, { as: "text", text: name }, { as: "close" });
    }
    const about = fieldOf(e, tag);
    const filled = about.type === "checkbox" || about.type === "radio" ? e.checked : Boolean(tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT" ? e.value : e.textContent.trim());
    const part = { as: "field", ...about, filled, faint: hidden };
    if (!hidden && !held) can(Object.assign(part, { disabled: Boolean(e.disabled || e.readOnly) }), e);
    // Also behind the last words that are given: the page may be the person's by a field far down.
    parts.push(part);
  }

  /** `held`: in something that has a number; what is in it gets none of its own. */
  function walk(node, plain, was, held) {
    if (lost) return;
    if (++nodes > 200_000 || path.length > 500) return void (lost = true);
    if (typeOf(node) === 3) return void (was.unseen || was.faint || was.off || text(plain ? node.data : node.data.replace(/\s+/g, " "), plain));
    if (typeOf(node) !== 1 || node === globalThis.karyaBar) return;
    const tag = tagOf(node);
    if (silent.has(tag)) return;
    let s = stateOf(node, was);
    if (!s) return;
    if (mute.has(tag)) s = { ...s, faint: true };
    if (tag === "BR") return add({ as: "line" });
    if (["IFRAME", "FRAME", "OBJECT", "EMBED"].includes(tag) && (!s.unseen || tag !== "OBJECT")) {
      if (s.unseen) return;
      const { width, height } = node.getBoundingClientRect();
      if (width > 2 && height > 2) frames.push(String((tag === "OBJECT" ? node.data : node.src) ?? ""));
      if (tag !== "OBJECT") return;
    }
    const inner = (now, inHeld) => {
      path.push(node);
      for (const child of childrenOf(node, tag)) walk(child, plain || tag === "PRE", now, inHeld);
      path.pop();
    };
    if (isField(node, tag)) {
      field(node, tag, s, held);
      return isEditor(node) ? inner({ ...s, faint: true }, true) : undefined;
    }
    const hidden = s.unseen || s.faint || s.off;
    if (tag === "IMG") return void (node.alt && !hidden && add({ as: "open", kind: "image" }, { as: "text", text: short(node.alt) }, { as: "close" }));

    const block = !inline.has(tag);
    if (block) add({ as: "line" });
    const kind = hidden || held ? null : kindOf(node, tag);
    const numbered = kind && kind !== "heading";
    const opened = Boolean(kind) && (!cut || node === wanted?.e);
    if (opened && numbered) {
      const { name } = nameOf(node, tag);
      parts.push(can({ as: "open", kind, name, ...leads(node, path.toReversed()) }, node));
      // A button that is only a picture.
      if (!wordsOf(node).said) text(name);
    } else if (opened) parts.push({ as: "open", kind });
    inner(s, held || Boolean(numbered));
    if (opened) parts.push({ as: "close" });
    if (block) add({ as: "line" });
    else if (tag === "TD" || tag === "TH") add({ as: "text", text: " " });
  }

  if (frame && !(innerWidth > 2 && innerHeight > 2 && (globalThis.frameElement?.checkVisibility({ visibilityProperty: true }) ?? true))) return null;
  const root = doc.scrollingElement;
  const all = doc.documentElement;
  // All of it: a script can put a field beside the body too.
  if (all) walk(all, false, { ...start, over: root?.scrollLeft || 0, down: root?.scrollTop || 0 }, false);
  if (frame) return { url: location.href, parts: parts.filter((p) => p.as === "field"), frames, solved: false, cut, lost };

  // Two with the same name are told apart by what stands beside them, and buttons and fields in a row always have it
  // with them. Whether it is shown or not, it has to be the same at the click: a page that shows its rows anew uses
  // the old button for another row.
  const nameIn = ({ part }) => (part.as === "field" ? (part.names[0] ?? part.type) : part.name);
  const alike = (key) => {
    const all = new Map();
    for (const f of found) all.set(key(f), [...(all.get(key(f)) ?? []), f]);
    return all;
  };
  const same = alike(nameIn);
  const places = new Map();
  for (const f of found) {
    const others = same.get(nameIn(f)).filter((o) => o !== f).slice(0, 50).map((o) => o.e);
    const { shown, whole } = placeOf(f.e, f.known, others);
    if (shown && (others.length || f.part.kind !== "link") && !nameIn(f).includes(shown)) f.part.row = short(shown, 60);
    places.set(f, { others, whole });
  }
  // What is still the same gets a number, which stands apart from all that the page can write.
  for (const twins of alike((f) => JSON.stringify([nameIn(f), f.part.row])).values()) if (twins.length > 1) twins.forEach((f, i) => (f.part.which = `${i + 1} of ${twins.length}`));
  found.forEach((f, i) => {
    const { part, e, known } = f;
    const { others, whole } = places.get(f);
    if (!(first && i < 2_000) && e !== wanted?.e) return;
    const is = isOf(e, known, whole);
    if (first && i < 2_000) {
      kept.set(first + i, { e, is });
      part.number = first + i;
    }
    if (e !== wanted?.e) return;
    Object.assign(part, { wanted: true, is, changed: is !== wanted.is });
    Object.assign(wanted, { known, others });
  });
  const solved = [...doc.querySelectorAll("[name=g-recaptcha-response],[name=h-captcha-response],[name=cf-turnstile-response]")].some((e) => e.value);
  return { url: location.href, parts, frames, solved, cut, lost };
}

/**
 * Shows the bar with these words, or takes it away without any. The page cannot see into it; it can take it away,
 * and then it is back with the next page or call.
 */
export function bar(id, words) {
  // A page can name something like these, and then it is in their place: `<img name=createElement>`.
  const page = (name) => (globalThis.Document?.prototype[name] ?? document[name]).bind(document);
  globalThis.karyaBar?.remove();
  // One that this extension left before it was loaded anew. What the page itself calls so stays, with what is in it.
  const old = page("getElementById")(id);
  const its = old && !old.childElementCount && globalThis.chrome?.dom?.openOrClosedShadowRoot?.(old);
  if (its && its.childElementCount === 2 && !its.querySelector("input, iframe")) old.remove();
  if (!words) return;
  const host = (globalThis.karyaBar = page("createElement")("div"));
  host.id = id;
  // `important`, so that the page's own rules do not hide it.
  const set = (e, style) => Object.entries(style).forEach(([name, value]) => e.style.setProperty(name, value, "important"));
  set(host, {
    all: "initial", position: "fixed", inset: "auto 16px 16px auto", display: "flex", "align-items": "center", gap: "12px", "max-width": "min(480px, calc(100vw - 32px))", "box-sizing": "border-box",
    padding: "8px 8px 8px 16px", "border-radius": "8px", background: "#1f2328", color: "#ffffff", font: "14px/20px system-ui, sans-serif", "z-index": "2147483647",
  });
  const root = host.attachShadow({ mode: "closed" });
  const said = page("createElement")("span");
  said.textContent = words.text;
  said.setAttribute("role", "status");
  const stop = page("createElement")("button");
  stop.textContent = words.stop;
  set(stop, { padding: "8px 16px", border: "0", "border-radius": "4px", background: "#ffffff", color: "#1f2328", font: "inherit", "font-weight": "600", cursor: "pointer" });
  // A click that the page makes itself does not count.
  stop.addEventListener("click", (e) => e.isTrusted && chrome.runtime.sendMessage({ type: "stop" }).catch(() => {}));
  root.append(said, stop);
  // Above everything else of the page. While a dialog holds the page, only what is in it can be clicked.
  ([...page("querySelectorAll")("dialog:modal")].at(-1) ?? page("querySelector")(":root")).append(host);
  host.popover = "manual";
  host.showPopover();
}
