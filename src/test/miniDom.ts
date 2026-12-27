// The smallest DOM that react-dom/client renders into, for tests of components without a browser
// (the project has no jsdom). Elements, text, attributes, listeners and form values only: no layout, no CSS,
// key presses reach only window listeners (`pressKey`), other events are sent with `emit` (capture
// listeners from the root down, then the others back up; `stopPropagation` ends the walk), hit
// testing is the test's (`document.hitTest`) and animation frames run when the test says
// (`frame`). Call `installMiniDom()` before importing react-dom, which checks for a DOM when it loads.

type Listener = (e: unknown) => void;
type ListenerOptions = boolean | { capture?: boolean } | undefined;
const isCapture = (o: ListenerOptions) => (typeof o === "boolean" ? o : !!o?.capture);

class MiniNode {
  parentNode: MiniNode | null = null;
  childNodes: MiniNode[] = [];
  private listeners = new Map<string, Set<Listener>>();
  private captureListeners = new Map<string, Set<Listener>>();
  constructor(
    readonly nodeType: number,
    readonly nodeName: string,
    readonly ownerDocument: MiniDocument | null,
  ) {}
  get firstChild() {
    return this.childNodes[0] ?? null;
  }
  get lastChild() {
    return this.childNodes[this.childNodes.length - 1] ?? null;
  }
  get nextSibling(): MiniNode | null {
    const p = this.parentNode;
    if (!p) return null;
    return p.childNodes[p.childNodes.indexOf(this) + 1] ?? null;
  }
  get textContent(): string {
    return this.childNodes.map((c) => c.textContent).join("");
  }
  set textContent(text: string) {
    for (const c of this.childNodes) c.parentNode = null;
    this.childNodes = [];
    if (text !== "" && this.ownerDocument) this.appendChild(this.ownerDocument.createTextNode(text));
  }
  appendChild(child: MiniNode) {
    return this.insertBefore(child, null);
  }
  insertBefore(child: MiniNode, before: MiniNode | null) {
    child.parentNode?.removeChild(child);
    const at = before ? this.childNodes.indexOf(before) : -1;
    if (before && at < 0) throw new Error("insertBefore: the reference node is not a child");
    this.childNodes.splice(at < 0 ? this.childNodes.length : at, 0, child);
    child.parentNode = this;
    return child;
  }
  removeChild(child: MiniNode) {
    const at = this.childNodes.indexOf(child);
    if (at < 0) throw new Error("removeChild: not a child");
    // As in a browser: focus inside a removed element goes back to the body, without a blur event.
    const doc = this.ownerDocument;
    if (doc && child.contains(doc.activeElement)) doc.activeElement = doc.body;
    this.childNodes.splice(at, 1);
    child.parentNode = null;
    return child;
  }
  contains(other: MiniNode | null): boolean {
    for (let n = other; n; n = n.parentNode) if (n === this) return true;
    return false;
  }
  addEventListener(type: string, fn: Listener, options?: ListenerOptions) {
    const map = isCapture(options) ? this.captureListeners : this.listeners;
    let set = map.get(type);
    if (!set) map.set(type, (set = new Set()));
    set.add(fn);
  }
  removeEventListener(type: string, fn: Listener, options?: ListenerOptions) {
    (isCapture(options) ? this.captureListeners : this.listeners).get(type)?.delete(fn);
  }
  /** Calls this node's own listeners for `type`: the capture ones, the others, or both (no propagation). */
  dispatch(type: string, e: unknown, phase?: "capture" | "bubble") {
    if (phase !== "bubble") for (const fn of [...(this.captureListeners.get(type) ?? [])]) fn(e);
    if (phase !== "capture") for (const fn of [...(this.listeners.get(type) ?? [])]) fn(e);
  }
}

class MiniText extends MiniNode {
  constructor(
    public nodeValue: string,
    doc: MiniDocument,
  ) {
    super(3, "#text", doc);
  }
  get textContent() {
    return this.nodeValue;
  }
  set textContent(text: string) {
    this.nodeValue = text;
  }
  get data() {
    return this.nodeValue;
  }
}

export class MiniElement extends MiniNode {
  readonly attributes = new Map<string, string>();
  readonly style: Record<string, string> & { setProperty(k: string, v: string): void; removeProperty(k: string): void };
  readonly tagName: string;
  constructor(
    tag: string,
    readonly namespaceURI: string,
    doc: MiniDocument,
  ) {
    super(1, tag.toUpperCase(), doc);
    this.tagName = this.nodeName;
    const style = {} as MiniElement["style"];
    Object.defineProperty(style, "setProperty", { value: (k: string, v: string) => (style[k] = v) });
    Object.defineProperty(style, "removeProperty", { value: (k: string) => delete style[k] });
    this.style = style;
  }
  get localName() {
    return this.nodeName.toLowerCase();
  }
  setAttribute(name: string, value: unknown) {
    this.attributes.set(name, String(value));
  }
  setAttributeNS(_ns: string | null, name: string, value: unknown) {
    this.setAttribute(name, value);
  }
  getAttribute(name: string) {
    return this.attributes.get(name) ?? null;
  }
  hasAttribute(name: string) {
    return this.attributes.has(name);
  }
  getAttributeNames() {
    return [...this.attributes.keys()];
  }
  removeAttribute(name: string) {
    this.attributes.delete(name);
  }
  removeAttributeNS(_ns: string | null, name: string) {
    this.removeAttribute(name);
  }
  get className() {
    return this.getAttribute("class") ?? "";
  }
  /** A select's options, which react-dom marks selected for a controlled `value`. */
  get options(): MiniElement[] {
    return findAll(this, (el) => el.localName === "option");
  }
  selected = false;
  private ownValue = "";
  /** An option's value (its text without one), a select's selected option, any other element's own value. */
  get value(): string {
    if (this.localName === "option") return this.getAttribute("value") ?? this.textContent;
    if (this.localName === "select") {
      const options = this.options;
      return (options.find((o) => o.selected) ?? options[0])?.value ?? "";
    }
    return this.ownValue;
  }
  set value(v: unknown) {
    const text = String(v);
    if (this.localName === "option") this.setAttribute("value", text);
    else if (this.localName === "select") for (const o of this.options) o.selected = o.value === text;
    else this.ownValue = text;
  }
  /**
   * Selector lists of tag names and single classes only (`"select, .player-settings"`);
   * `:focus-visible` never matches (no keyboard focus here).
   */
  matches(selector: string): boolean {
    return selector.split(",").some((part) => {
      const s = part.trim();
      if (s.startsWith(".")) return hasClass(this, s.slice(1));
      return /^[a-z][a-z0-9-]*$/i.test(s) && s.toLowerCase() === this.localName;
    });
  }
  closest(selector: string): MiniElement | null {
    for (let n: MiniNode | null = this; n; n = n.parentNode) if (n instanceof MiniElement && n.matches(selector)) return n;
    return null;
  }
  getBoundingClientRect() {
    return { left: 0, right: 0, top: 0, bottom: 0, x: 0, y: 0, width: 0, height: 0 };
  }
  /** Focus moves here (focusin, as a mouse press or `focus()` gives it). */
  focus() {
    const doc = this.ownerDocument;
    if (!doc || doc.activeElement === this) return;
    const from = doc.activeElement;
    doc.activeElement = this;
    if (from && from !== doc.body) emit(from, "focusout", { relatedTarget: this });
    emit(this, "focusin", { relatedTarget: from === doc.body ? null : from });
  }
  /** A text field's selection (react-dom saves and restores it around commits); not tracked. */
  selectionStart = 0;
  selectionEnd = 0;
  select() {}
  blur() {
    const doc = this.ownerDocument;
    if (!doc || doc.activeElement !== this) return;
    doc.activeElement = doc.body;
    emit(this, "focusout", { relatedTarget: null });
  }
}

class MiniDocument extends MiniNode {
  readonly documentElement: MiniElement;
  readonly body: MiniElement;
  activeElement: MiniElement | null = null;
  /**
   * Present, so react-dom sees native `input` events (it checks `"oninput" in document` when it
   * loads) and does not fall back to old IE's attachEvent, which this DOM does not have.
   */
  oninput: null = null;
  defaultView: unknown = null;
  /** What `elementFromPoint` finds: set by the test (nothing by default). */
  hitTest: (x: number, y: number) => MiniElement | null = () => null;
  constructor() {
    super(9, "#document", null);
    this.documentElement = new MiniElement("html", HTML_NS, this);
    this.body = new MiniElement("body", HTML_NS, this);
    this.appendChild(this.documentElement);
    this.documentElement.appendChild(this.body);
    this.activeElement = this.body;
  }
  createElement(tag: string) {
    return new MiniElement(tag, HTML_NS, this);
  }
  createElementNS(ns: string, tag: string) {
    return new MiniElement(tag, ns, this);
  }
  createTextNode(text: string) {
    return new MiniText(text, this);
  }
  elementFromPoint(x: number, y: number) {
    return this.hitTest(x, y);
  }
}

const HTML_NS = "http://www.w3.org/1999/xhtml";

/** Every element below `root` (depth first) that `match` accepts. */
export function findAll(root: MiniNode, match: (el: MiniElement) => boolean): MiniElement[] {
  const out: MiniElement[] = [];
  const walk = (n: MiniNode) => {
    if (n instanceof MiniElement && match(n)) out.push(n);
    n.childNodes.forEach(walk);
  };
  root.childNodes.forEach(walk);
  return out;
}

export const hasClass = (el: MiniElement, cls: string) => el.className.split(/\s+/).includes(cls);

/**
 * Sends an event of `type` to `target` as a browser does: capture listeners from the document down,
 * then the others from `target` back up (React listens on the root container, in both phases, so
 * `onClickCapture` runs before a child's `onClick`). `stopPropagation` ends the walk. `init` adds
 * fields such as clientX or relatedTarget.
 */
export function emit(target: MiniNode, type: string, init: Record<string, unknown> = {}) {
  const e = {
    type,
    target,
    bubbles: true,
    timeStamp: 0,
    defaultPrevented: false,
    button: 0,
    buttons: 0,
    clientX: 0,
    clientY: 0,
    relatedTarget: null,
    getModifierState: () => false,
    preventDefault() {
      e.defaultPrevented = true;
    },
    stopPropagation() {
      stopped = true;
    },
    ...init,
  };
  let stopped = false;
  const path: MiniNode[] = [];
  for (let n: MiniNode | null = target; n; n = n.parentNode) path.push(n);
  for (let i = path.length - 1; i >= 0 && !stopped; i--) path[i].dispatch(type, e, "capture");
  for (let i = 0; i < path.length && !stopped; i++) path[i].dispatch(type, e, "bubble");
  return e;
}

/** Sets `window`, `document` and friends on globalThis; returns the document and a fresh container. */
export function installMiniDom(storage: Record<string, string> = {}) {
  const doc = new MiniDocument();
  const store = new Map(Object.entries(storage));
  const winListeners = new MiniNode(0, "#window", null);
  const frames = new Map<number, FrameRequestCallback>();
  let lastFrame = 0;
  class HTMLIFrameElement {}
  /** Only the ready states the players compare with; media elements here are plain MiniElements. */
  class HTMLMediaElement {
    static readonly HAVE_METADATA = 1;
  }
  const win = {
    document: doc,
    navigator: { userAgent: "node" },
    localStorage: {
      getItem: (k: string) => store.get(k) ?? null,
      setItem: (k: string, v: string) => void store.set(k, String(v)),
      removeItem: (k: string) => void store.delete(k),
    },
    addEventListener: winListeners.addEventListener.bind(winListeners),
    removeEventListener: winListeners.removeEventListener.bind(winListeners),
    // Looked up on each call, so vi.useFakeTimers() reaches them.
    setTimeout: (fn: () => void, ms?: number) => globalThis.setTimeout(fn, ms),
    clearTimeout: (id?: ReturnType<typeof setTimeout>) => globalThis.clearTimeout(id),
    requestAnimationFrame: (fn: FrameRequestCallback) => {
      frames.set(++lastFrame, fn);
      return lastFrame;
    },
    cancelAnimationFrame: (id: number) => void frames.delete(id),
    HTMLElement: MiniElement,
    HTMLIFrameElement,
    HTMLMediaElement,
    event: undefined,
    /** react-dom saves and restores text selections around commits; there are none here. */
    getSelection: () => null,
  };
  doc.defaultView = win;
  const g = globalThis as Record<string, unknown>;
  g.window = win;
  g.document = doc;
  g.HTMLElement = MiniElement;
  g.HTMLIFrameElement = HTMLIFrameElement;
  g.HTMLMediaElement = HTMLMediaElement;
  g.IS_REACT_ACT_ENVIRONMENT = true;
  const container = doc.createElement("div");
  doc.body.appendChild(container);
  /** A key press as the window sees it (target: the body), with optional modifiers. */
  const pressKey = (key: string, mods: { ctrl?: boolean; shift?: boolean; alt?: boolean; repeat?: boolean } = {}) =>
    winListeners.dispatch("keydown", {
      key,
      code: key.length === 1 ? (/[0-9]/.test(key) ? `Digit${key}` : `Key${key.toUpperCase()}`) : key,
      target: doc.body,
      repeat: !!mods.repeat,
      ctrlKey: !!mods.ctrl,
      altKey: !!mods.alt,
      shiftKey: !!mods.shift,
      metaKey: false,
      getModifierState: () => false,
      preventDefault() {},
      stopImmediatePropagation() {},
    });
  /** Runs the animation frames requested so far (those they request wait for the next call). */
  const frame = () => {
    const due = [...frames];
    frames.clear();
    for (const [, fn] of due) fn(0);
  };
  return { document: doc, container, storage: store, pressKey, frame };
}
