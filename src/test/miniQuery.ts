// `querySelector` / `querySelectorAll` (and `dataset`) for the mini DOM, for tests of components
// that look their own elements up: the menu and the dialog (focus), the sidebar (arrow keys).
// Selectors: lists of compounds joined by a space or `>`; a compound is a tag, `.class`,
// `[attr]`, `[attr="value"]`, `:disabled`, `:scope` and `:not(compound)`. Anything else throws,
// so a test never passes on a selector that silently matched nothing.

import { findAll, hasClass, MiniElement } from "./miniDom";

interface Compound {
  tag: string | null;
  classes: string[];
  attrs: { name: string; value: string | null }[];
  disabled: boolean;
  scope: boolean;
  nots: Compound[];
}

/** One selector of a list: compounds from left to right, each with how it follows the one before. */
type Chain = { compound: Compound; child: boolean }[];

function parseCompound(text: string, whole: string): Compound {
  const c: Compound = { tag: null, classes: [], attrs: [], disabled: false, scope: false, nots: [] };
  let rest = text;
  const take = (re: RegExp) => {
    const m = re.exec(rest);
    if (m) rest = rest.slice(m[0].length);
    return m;
  };
  while (rest !== "") {
    let m: RegExpExecArray | null;
    if ((m = take(/^[a-z][a-z0-9-]*/i))) c.tag = m[0].toLowerCase();
    else if ((m = take(/^\.([\w-]+)/))) c.classes.push(m[1]);
    else if ((m = take(/^\[([\w-]+)(?:="([^"]*)")?\]/))) c.attrs.push({ name: m[1], value: m[2] ?? null });
    else if (take(/^:disabled/)) c.disabled = true;
    else if (take(/^:scope/)) c.scope = true;
    else if ((m = take(/^:not\(([^()]*)\)/))) c.nots.push(parseCompound(m[1].trim(), whole));
    else throw new Error(`miniQuery: "${whole}" is more than this DOM's selectors understand (at "${rest}")`);
  }
  return c;
}

function parse(selector: string): Chain[] {
  // Commas, spaces and `>` inside brackets, quotes or :not() belong to the compound.
  const chains: Chain[] = [];
  let chain: Chain = [];
  let compound = "";
  let child = false;
  let depth = 0;
  let quoted = false;
  const endCompound = () => {
    if (compound === "") return;
    chain.push({ compound: parseCompound(compound, selector), child });
    compound = "";
    child = false;
  };
  for (const ch of selector) {
    if (ch === '"') quoted = !quoted;
    if (!quoted && (ch === "[" || ch === "(")) depth++;
    if (!quoted && (ch === "]" || ch === ")")) depth--;
    if (quoted || depth > 0) compound += ch;
    else if (ch === ",") {
      endCompound();
      chains.push(chain);
      chain = [];
    } else if (ch === ">") {
      endCompound();
      child = true;
    } else if (/\s/.test(ch)) endCompound();
    else compound += ch;
  }
  endCompound();
  chains.push(chain);
  if (chains.some((c) => c.length === 0)) throw new Error(`miniQuery: "${selector}" has an empty selector`);
  return chains;
}

function matchesCompound(el: MiniElement, c: Compound, scope: MiniElement | null): boolean {
  if (c.tag !== null && c.tag !== el.localName) return false;
  if (c.scope && el !== scope) return false;
  if (c.disabled && !el.hasAttribute("disabled")) return false;
  if (!c.classes.every((cls) => hasClass(el, cls))) return false;
  if (!c.attrs.every((a) => (a.value === null ? el.hasAttribute(a.name) : el.getAttribute(a.name) === a.value))) return false;
  return c.nots.every((n) => !matchesCompound(el, n, scope));
}

const parentOf = (el: MiniElement) => (el.parentNode instanceof MiniElement ? el.parentNode : null);

/** Whether `el` ends `chain[..=at]`, looking up through its ancestors for the parts before. */
function matchesChain(el: MiniElement, chain: Chain, at: number, scope: MiniElement | null): boolean {
  if (!matchesCompound(el, chain[at].compound, scope)) return false;
  if (at === 0) return true;
  if (chain[at].child) {
    const parent = parentOf(el);
    return parent !== null && matchesChain(parent, chain, at - 1, scope);
  }
  for (let up = parentOf(el); up; up = parentOf(up)) if (matchesChain(up, chain, at - 1, scope)) return true;
  return false;
}

function queryAll(root: Parameters<typeof findAll>[0], selector: string): MiniElement[] {
  const chains = parse(selector);
  const scope = root instanceof MiniElement ? root : null;
  return findAll(root, (el) => chains.some((chain) => matchesChain(el, chain, chain.length - 1, scope)));
}

/** `data-foo-bar` attributes as `dataset.fooBar` (read only). */
function datasetOf(el: MiniElement): Record<string, string | undefined> {
  return new Proxy(
    {},
    { get: (_, key) => (typeof key === "string" ? (el.getAttribute(`data-${key.replace(/[A-Z]/g, (c) => `-${c.toLowerCase()}`)}`) ?? undefined) : undefined) },
  );
}

/** Gives the mini DOM's elements and `doc` the lookups above. Call once, after `installMiniDom()`. */
export function installMiniQuery(doc: object) {
  for (const proto of [MiniElement.prototype, Object.getPrototypeOf(doc)] as object[]) {
    Object.defineProperty(proto, "querySelectorAll", {
      configurable: true,
      value(this: Parameters<typeof findAll>[0], selector: string) {
        return queryAll(this, selector);
      },
    });
    Object.defineProperty(proto, "querySelector", {
      configurable: true,
      value(this: Parameters<typeof findAll>[0], selector: string) {
        return queryAll(this, selector)[0] ?? null;
      },
    });
  }
  Object.defineProperty(MiniElement.prototype, "dataset", {
    configurable: true,
    get(this: MiniElement) {
      return datasetOf(this);
    },
  });
}
