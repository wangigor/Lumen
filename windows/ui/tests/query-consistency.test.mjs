import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import vm from "node:vm";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(__dirname, "../../..");
const UI_DIR = path.resolve(__dirname, "..");

function createFakeClassList() {
  const set = new Set();
  return {
    add(...names) {
      for (const n of names) if (n) set.add(String(n));
    },
    remove(...names) {
      for (const n of names) set.delete(String(n));
    },
    toggle(name, force) {
      const key = String(name);
      if (force === undefined) {
        if (set.has(key)) {
          set.delete(key);
          return false;
        }
        set.add(key);
        return true;
      }
      if (force) {
        set.add(key);
        return true;
      }
      set.delete(key);
      return false;
    },
    contains(name) {
      return set.has(String(name));
    },
    get _set() {
      return set;
    },
    toString() {
      return Array.from(set).join(" ");
    },
  };
}

function createFakeNode(tagName, id = "") {
  const listeners = new Map();
  const attrs = new Map();
  const style = {};
  const node = {
    nodeType: tagName === "#text" ? 3 : tagName === "#fragment" ? 11 : 1,
    tagName: String(tagName || "DIV").toUpperCase(),
    id,
    dataset: {},
    style,
    hidden: false,
    disabled: false,
    open: false,
    value: "",
    title: "",
    src: "",
    href: "",
    selectionStart: 0,
    selectionEnd: 0,
    scrollTop: 0,
    scrollLeft: 0,
    scrollWidth: 0,
    scrollHeight: 0,
    clientHeight: 300,
    offsetHeight: 44,
    parentNode: null,
    childNodes: [],
    classList: createFakeClassList(),
    _text: "",
    get className() {
      return this.classList.toString();
    },
    set className(val) {
      this.classList._set.clear();
      for (const part of String(val || "").split(/\s+/)) {
        if (part) this.classList.add(part);
      }
    },
    get firstChild() {
      return this.childNodes[0] || null;
    },
    get lastChild() {
      return this.childNodes[this.childNodes.length - 1] || null;
    },
    get children() {
      return this.childNodes.filter((c) => c.nodeType === 1);
    },
    get textContent() {
      if (this.childNodes.length === 0) return this._text;
      return this.childNodes.map((c) => c.textContent).join("");
    },
    set textContent(val) {
      for (const c of this.childNodes) c.parentNode = null;
      this.childNodes = [];
      this._text = String(val ?? "");
    },
    get innerHTML() {
      return this.textContent;
    },
    set innerHTML(val) {
      this.textContent = String(val ?? "");
    },
    appendChild(child) {
      if (!child) return child;
      if (child.nodeType === 11) {
        const moved = child.childNodes.slice();
        child.childNodes = [];
        for (const c of moved) {
          c.parentNode = this;
          this.childNodes.push(c);
        }
        return child;
      }
      if (child.parentNode && typeof child.remove === "function") {
        child.remove();
      }
      child.parentNode = this;
      this.childNodes.push(child);
      return child;
    },
    insertBefore(child, ref) {
      if (!ref) return this.appendChild(child);
      const idx = this.childNodes.indexOf(ref);
      if (idx < 0) return this.appendChild(child);
      if (child.parentNode && typeof child.remove === "function") {
        child.remove();
      }
      child.parentNode = this;
      this.childNodes.splice(idx, 0, child);
      return child;
    },
    remove() {
      if (!this.parentNode) return;
      const idx = this.parentNode.childNodes.indexOf(this);
      if (idx >= 0) this.parentNode.childNodes.splice(idx, 1);
      this.parentNode = null;
    },
    replaceChildren(...nodes) {
      this.textContent = "";
      for (const n of nodes) this.appendChild(n);
    },
    setAttribute(k, v) {
      const key = String(k);
      const val = String(v);
      attrs.set(key, val);
      if (key === "class") this.className = val;
      if (key === "id") this.id = val;
    },
    getAttribute(k) {
      const key = String(k);
      return attrs.has(key) ? attrs.get(key) : null;
    },
    removeAttribute(k) {
      attrs.delete(String(k));
    },
    hasAttribute(k) {
      return attrs.has(String(k));
    },
    addEventListener(type, fn) {
      if (!listeners.has(type)) listeners.set(type, []);
      listeners.get(type).push(fn);
    },
    removeEventListener(type, fn) {
      const list = listeners.get(type);
      if (!list) return;
      const idx = list.indexOf(fn);
      if (idx >= 0) list.splice(idx, 1);
    },
    dispatchEvent(event) {
      const ev = Object.assign(
        {
          preventDefault() {},
          stopPropagation() {},
          target: this,
          currentTarget: this,
        },
        event || {}
      );
      const list = (listeners.get(ev.type) || []).slice();
      for (const fn of list) fn.call(this, ev);
      return true;
    },
    click() {
      this.dispatchEvent({ type: "click" });
    },
    focus() {},
    blur() {},
    select() {},
    setSelectionRange(start, end) {
      this.selectionStart = start;
      this.selectionEnd = end;
    },
    scrollIntoView() {},
    getBoundingClientRect() {
      return { top: 0, left: 0, right: 640, bottom: 44, width: 640, height: 44 };
    },
    closest(selector) {
      let cur = this;
      while (cur) {
        if (matchesSelector(cur, selector)) return cur;
        cur = cur.parentNode;
      }
      return null;
    },
    querySelector(selector) {
      return this.querySelectorAll(selector)[0] || null;
    },
    querySelectorAll(selector) {
      const matches = [];
      const visit = (cur) => {
        for (const child of cur.childNodes) {
          if (child.nodeType === 1) {
            if (matchesSelector(child, selector)) matches.push(child);
            visit(child);
          }
        }
      };
      visit(this);
      return matches;
    },
  };
  return node;
}

function matchesSelector(el, selector) {
  const parts = String(selector || "")
    .split(",")
    .map((s) => s.trim())
    .filter(Boolean);
  for (const part of parts) {
    if (part.startsWith(".")) {
      if (el.classList.contains(part.slice(1))) return true;
    } else if (part.startsWith("#")) {
      if (el.id === part.slice(1)) return true;
    } else if (part.startsWith("[") && part.endsWith("]")) {
      const attr = part.slice(1, -1).trim();
      if (el.hasAttribute(attr)) return true;
    } else if (el.tagName === part.toUpperCase()) {
      return true;
    }
  }
  return false;
}

function bootApp() {
  const byId = new Map();
  const postedMessages = [];
  const webviewListeners = [];
  const windowListeners = new Map();
  let rafSeq = 1;
  const rafQueue = new Map();

  const documentElement = createFakeNode("HTML");
  const head = createFakeNode("HEAD");
  const body = createFakeNode("BODY");
  documentElement.appendChild(head);
  documentElement.appendChild(body);

  const document = {
    documentElement,
    head,
    body,
    activeElement: null,
    getElementById(id) {
      if (!byId.has(id)) {
        const tag = id.includes("input") ? "INPUT" : "DIV";
        const el = createFakeNode(tag, id);
        if (tag === "INPUT") {
          el.focus = () => {
            document.activeElement = el;
          };
        }
        body.appendChild(el);
        byId.set(id, el);
      }
      return byId.get(id);
    },
    createElement(tag) {
      return createFakeNode(tag);
    },
    createElementNS(_ns, tag) {
      return createFakeNode(tag);
    },
    createTextNode(text) {
      const n = createFakeNode("#text");
      n._text = String(text ?? "");
      return n;
    },
    createDocumentFragment() {
      return createFakeNode("#fragment");
    },
    querySelector(sel) {
      if (sel.startsWith("#")) {
        const id = sel.slice(1).split(/\s+/)[0];
        return this.getElementById(id);
      }
      return body.querySelector(sel);
    },
    querySelectorAll(sel) {
      return body.querySelectorAll(sel);
    },
    addEventListener(type, fn) {
      documentElement.addEventListener(type, fn);
    },
    removeEventListener(type, fn) {
      documentElement.removeEventListener(type, fn);
    },
    dispatchEvent(event) {
      return documentElement.dispatchEvent(event);
    },
  };

  const locales = {
    en: JSON.parse(fs.readFileSync(path.join(REPO_ROOT, "locales/en.json"), "utf8")),
    "zh-Hans": JSON.parse(fs.readFileSync(path.join(REPO_ROOT, "locales/zh-Hans.json"), "utf8")),
  };

  const sandbox = {
    console,
    Math,
    Date,
    JSON,
    Map,
    Set,
    WeakMap,
    Array,
    Object,
    String,
    Number,
    Boolean,
    RegExp,
    Promise,
    Error,
    TypeError,
    URL,
    encodeURIComponent,
    decodeURIComponent,
    setTimeout,
    clearTimeout,
    setInterval,
    clearInterval,
    document,
    navigator: {
      language: "zh-CN",
      clipboard: { writeText: async () => {} },
    },
    location: { hash: "", href: "https://lumen-local.invalid/" },
    matchMedia: () => ({ matches: false, addEventListener() {} }),
    getComputedStyle: () => ({ getPropertyValue: () => "" }),
    requestAnimationFrame(cb) {
      const id = rafSeq++;
      rafQueue.set(id, cb);
      return id;
    },
    cancelAnimationFrame(id) {
      rafQueue.delete(id);
    },
    chrome: {
      webview: {
        postMessage(msg) {
          postedMessages.push(JSON.parse(JSON.stringify(msg)));
        },
        addEventListener(type, fn) {
          if (type === "message") webviewListeners.push(fn);
        },
      },
    },
    __LUMEN_LOCALES__: locales,
    __LUMEN_TEST__: {},
    addEventListener(type, fn) {
      if (!windowListeners.has(type)) windowListeners.set(type, []);
      windowListeners.get(type).push(fn);
    },
    removeEventListener(type, fn) {
      const list = windowListeners.get(type);
      if (!list) return;
      const idx = list.indexOf(fn);
      if (idx >= 0) list.splice(idx, 1);
    },
  };
  sandbox.window = sandbox;
  sandbox.globalThis = sandbox;

  const ctx = vm.createContext(sandbox);
  for (const relPath of ["i18n.js", "keybindings.js", "app.js"]) {
    const full = path.join(UI_DIR, relPath);
    vm.runInContext(fs.readFileSync(full, "utf8"), ctx, { filename: full });
  }

  const app = sandbox.window.__LUMEN_TEST__.app;
  postedMessages.length = 0;

  function typeText(text) {
    app.dom.searchInput.value = text;
    app.dom.searchInput.dispatchEvent({ type: "input", isComposing: false });
  }

  function pressKey(key, extra = {}) {
    document.dispatchEvent(
      Object.assign(
        {
          type: "keydown",
          key,
          code: key,
          ctrlKey: false,
          shiftKey: false,
          altKey: false,
          metaKey: false,
          isComposing: false,
        },
        extra
      )
    );
  }

  function sendHost(msg) {
    for (const fn of webviewListeners) {
      fn({ data: msg });
    }
  }

  return { app, document, postedMessages, typeText, pressKey, sendHost };
}

function makeFileRow(id, title, filePath) {
  return {
    id,
    title,
    subtitle: filePath,
    path: filePath,
    kind: "file",
    availability: "local",
    category_badge: "File",
    icon_data_uri: null,
    symbol: "file",
    snippet: null,
    has_preview: true,
    highlight_ranges: [],
  };
}

function baseStateUpdate(overrides = {}) {
  return Object.assign(
    {
      type: "state_update",
      query: "",
      scope_stack: [],
      results: [],
      selected_index: 0,
      panel_mode: "search",
      overlay: { type: "none" },
      file_dialog_banner: null,
      quick_switch_folders: [],
      hotkey_status: { active: true, shortcut: "Alt+Space", conflict: null },
      default_file_action: "open",
      dark_mode: false,
      theme_mode: "system",
      backdrop_active: false,
      locale: "zh-CN",
      index_status: { ready: true, indexing: false, total_items: 10, message: null },
      captured_context: null,
      pinned_snippets: [],
      clipboard_items: [],
      clipboard_migration_pending: false,
      show_onboarding: false,
      query_gen: 0,
      results_gen: 0,
      force_query_sync: false,
    },
    overrides
  );
}

test("rapid typing rejects out-of-order stale reply and blocks Enter until latest query_gen arrives", () => {
  const { app, postedMessages, typeText, pressKey, sendHost } = bootApp();

  // Seed initial acked query so results are non-empty before rapid typing.
  typeText("旧");
  assert.equal(postedMessages.at(-1).type, "query_changed");
  assert.equal(postedMessages.at(-1).query_gen, 1);
  sendHost({
    type: "results_update",
    query: "旧",
    scope_stack: [],
    results: [makeFileRow("file:old", "旧文件.txt", "C:\\docs\\旧文件.txt")],
    selected_index: 0,
    panel_mode: "search",
    query_gen: 1,
    results_gen: 10,
    force_query_sync: false,
  });
  assert.equal(app.state.results.length, 1);
  assert.equal(app.state.results[0].id, "file:old");

  // Rapidly type "青" then "青松" before responses arrive.
  typeText("青");
  assert.equal(postedMessages.at(-1).query_gen, 2);
  typeText("青松");
  assert.equal(postedMessages.at(-1).query_gen, 3);
  assert.equal(app.dom.searchInput.value, "青松");

  // Out-of-order response for "青" (query_gen: 2) arrives after "青松" (query_gen: 3) was sent.
  sendHost({
    type: "results_update",
    query: "青",
    scope_stack: [],
    results: [makeFileRow("file:qingshan", "青山.txt", "C:\\docs\\青山.txt")],
    selected_index: 0,
    panel_mode: "search",
    query_gen: 2,
    results_gen: 11,
    force_query_sync: false,
  });

  // Input stays "青松" and stale "青山.txt" is completely rejected.
  assert.equal(app.dom.searchInput.value, "青松");
  assert.equal(app.state.results[0].id, "file:old");
  assert.notEqual(app.state.results[0].title, "青山.txt");

  // Pressing Enter while query_gen 3 is still unacked must NOT activate stale rows!
  const beforeEnterCount = postedMessages.length;
  pressKey("Enter");
  assert.equal(
    postedMessages.slice(beforeEnterCount).filter((m) => m.type === "activate").length,
    0,
    "Enter must not activate stale results before latest query_gen ack arrives"
  );

  // Latest response for "青松" (query_gen: 3, results_gen: 12) arrives.
  sendHost({
    type: "results_update",
    query: "青松",
    scope_stack: [],
    results: [makeFileRow("file:qingsong", "青松.txt", "C:\\docs\\青松.txt")],
    selected_index: 0,
    panel_mode: "search",
    query_gen: 3,
    results_gen: 12,
    force_query_sync: false,
  });
  assert.equal(app.dom.searchInput.value, "青松");
  assert.equal(app.state.results[0].id, "file:qingsong");
  assert.equal(app.state.resultsGen, 12);

  // Now Enter activates the exact intended row with expected_id and results_gen.
  pressKey("Enter");
  assert.deepEqual(postedMessages.at(-1), {
    type: "activate",
    index: 0,
    alternate: false,
    expected_id: "file:qingsong",
    results_gen: 12,
  });
});

test("clearing input then immediately typing survives ambient empty state_update", () => {
  const { app, typeText, sendHost } = bootApp();

  typeText("旧词");
  sendHost({
    type: "results_update",
    query: "旧词",
    scope_stack: [],
    results: [makeFileRow("file:old", "旧词.md", "C:\\docs\\旧词.md")],
    selected_index: 0,
    panel_mode: "search",
    query_gen: 1,
    results_gen: 5,
    force_query_sync: false,
  });

  // Clear input via clear button, then immediately type "文件".
  app.dom.clearQueryBtn.click();
  typeText("文件");
  assert.equal(app.dom.searchInput.value, "文件");

  // Ambient empty state_update (e.g. engine event / async show probe) arrives with query: "".
  sendHost(
    baseStateUpdate({
      query: "",
      query_gen: 0,
      results_gen: 0,
      force_query_sync: false,
      dark_mode: true,
      show_onboarding: true,
      index_status: { ready: true, indexing: true, total_items: 420, message: null },
    })
  );

  // Input must remain "文件", ambient fields still apply, and onboarding must not hijack typing.
  assert.equal(app.dom.searchInput.value, "文件");
  assert.equal(app.state.darkMode, true);
  assert.equal(app.state.indexStatus.total_items, 420);
  assert.equal(app.state.showOnboarding, false);
});

test("IME composition is never wiped by ambient empty state_update", () => {
  const { app, postedMessages, sendHost } = bootApp();

  // Start IME composition with preedit text "qings".
  app.dom.searchInput.dispatchEvent({ type: "compositionstart" });
  app.dom.searchInput.value = "qings";
  app.dom.searchInput.dispatchEvent({ type: "input", isComposing: true });

  // No query_changed sent while composing.
  assert.equal(
    postedMessages.filter((m) => m.type === "query_changed").length,
    0
  );

  // Ambient empty state_update arrives mid-composition.
  sendHost(
    baseStateUpdate({
      query: "",
      query_gen: 0,
      force_query_sync: false,
      dark_mode: true,
    })
  );
  assert.equal(app.dom.searchInput.value, "qings");
  assert.equal(app.state.darkMode, true);

  // Commit IME composition as "青松".
  app.dom.searchInput.value = "青松";
  app.dom.searchInput.dispatchEvent({ type: "compositionend" });
  const lastQueryMsg = postedMessages.filter((m) => m.type === "query_changed").at(-1);
  assert.equal(lastQueryMsg.query, "青松");
  assert.equal(lastQueryMsg.query_gen, 1);
});

test("explicit host force_query_sync resets or rewrites input cleanly", () => {
  const { app, postedMessages, typeText, pressKey, sendHost } = bootApp();

  // User typed "青松" (unacked query_gen: 1).
  typeText("青松");
  assert.equal(app.dom.searchInput.value, "青松");

  // Host pushes folder scope with force_query_sync: true.
  sendHost(
    baseStateUpdate({
      query: "",
      scope_stack: [{ path: "C:\\docs", name: "docs" }],
      results: [makeFileRow("file:scoped", "inside.md", "C:\\docs\\inside.md")],
      selected_index: 0,
      query_gen: 1,
      results_gen: 20,
      force_query_sync: true,
    })
  );
  assert.equal(app.dom.searchInput.value, "");
  assert.equal(app.state.scopeStack.length, 1);
  assert.equal(app.state.results[0].id, "file:scoped");

  // Enter immediately activates the host-synced result without getting stuck on pending ack.
  pressKey("Enter");
  assert.deepEqual(postedMessages.at(-1), {
    type: "activate",
    index: 0,
    alternate: false,
    expected_id: "file:scoped",
    results_gen: 20,
  });

  // Host command rewrite (e.g. tray translate -> "tr ") updates input value.
  sendHost(
    baseStateUpdate({
      query: "tr ",
      results: [],
      query_gen: 1,
      results_gen: 21,
      force_query_sync: true,
    })
  );
  assert.equal(app.dom.searchInput.value, "tr ");
});

test("ArrowDown selection stays pinned to row B when late Lane 2 results_update shifts it from index 1 to 3", () => {
  const { app, postedMessages, typeText, pressKey, sendHost } = bootApp();

  typeText("doc");
  const rowA = makeFileRow("C:\\docs\\a.md", "a.md", "C:\\docs\\a.md");
  const rowB = makeFileRow("C:\\docs\\b.md", "b.md", "C:\\docs\\b.md");
  const rowC = makeFileRow("C:\\docs\\c.md", "c.md", "C:\\docs\\c.md");

  // Lane 1 arrives with row B at index 1.
  sendHost({
    type: "results_update",
    query: "doc",
    scope_stack: [],
    results: [rowA, rowB, rowC],
    selected_index: 0,
    panel_mode: "search",
    query_gen: 1,
    results_gen: 30,
    force_query_sync: false,
  });

  // User navigates down to row B (index 1).
  pressKey("ArrowDown");
  assert.equal(app.state.selectedIndex, 1);
  assert.equal(app.state.selectedRowId, "C:\\docs\\b.md");
  assert.equal(app.state.navigatedSelection, true);

  // Late Lane 2 results_update inserts 2 body hits above, moving row B to index 3!
  const body1 = makeFileRow("C:\\docs\\body1.md", "body1.md", "C:\\docs\\body1.md");
  const body2 = makeFileRow("C:\\docs\\body2.md", "body2.md", "C:\\docs\\body2.md");
  sendHost({
    type: "results_update",
    query: "doc",
    scope_stack: [],
    results: [body1, body2, rowA, rowB, rowC],
    selected_index: 1,
    panel_mode: "search",
    query_gen: 1,
    results_gen: 31,
    force_query_sync: false,
  });

  // Selection stays glued to row B at its new index 3.
  assert.equal(app.state.selectedIndex, 3);
  assert.equal(app.state.selectedRowId, "C:\\docs\\b.md");
  assert.equal(app.state.resultsGen, 31);

  // Pressing Enter activates row B at index 3 with exact expected_id and results_gen!
  pressKey("Enter");
  assert.deepEqual(postedMessages.at(-1), {
    type: "activate",
    index: 3,
    alternate: false,
    expected_id: "C:\\docs\\b.md",
    results_gen: 31,
  });
});

test("same-query re-search after folder scope switch and breadcrumb jump sends fresh query_gen", () => {
  const { app, postedMessages, typeText, sendHost } = bootApp();

  typeText("alpha");
  assert.equal(postedMessages.filter((m) => m.type === "query_changed").length, 1);
  assert.equal(postedMessages.at(-1).query_gen, 1);

  // No-op duplicate input for the exact same query does NOT increment query_gen.
  typeText("alpha");
  assert.equal(postedMessages.filter((m) => m.type === "query_changed").length, 1);

  // Push nested folder scope with force_query_sync: true (clears input & aligns lastSentQuery).
  sendHost(
    baseStateUpdate({
      query: "",
      scope_stack: [
        { path: "C:\\Work", name: "Work" },
        { path: "C:\\Work\\Sub", name: "Sub" },
      ],
      results: [],
      query_gen: 1,
      results_gen: 40,
      force_query_sync: true,
    })
  );
  assert.equal(app.dom.searchInput.value, "");

  // Typing the same query "alpha" inside the new folder scope emits query_gen: 2.
  typeText("alpha");
  const qcAfterScope = postedMessages.filter((m) => m.type === "query_changed").at(-1);
  assert.equal(qcAfterScope.query, "alpha");
  assert.equal(qcAfterScope.query_gen, 2);
  assert.equal(qcAfterScope.scope_stack.length, 2);

  // Clicking parent breadcrumb chip ("Work") re-triggers query_changed with truncated scope_stack & query_gen: 3.
  const chips = app.dom.scopeChips.querySelectorAll(".scope-chip");
  assert.equal(chips.length, 2);
  chips[0].click();
  const qcAfterCrumb = postedMessages.filter((m) => m.type === "query_changed").at(-1);
  assert.equal(qcAfterCrumb.query, "alpha");
  assert.equal(qcAfterCrumb.query_gen, 3);
  assert.deepEqual(qcAfterCrumb.scope_stack, [{ path: "C:\\Work", name: "Work" }]);
});

test("contextmenu and file drag include expected_id + results_gen and block while query ack is pending", () => {
  const { app, document, postedMessages, typeText, sendHost } = bootApp();

  typeText("report");
  const row0 = makeFileRow("file:r0", "report0.txt", "C:\\docs\\report0.txt");
  const row1 = makeFileRow("file:r1", "report1.txt", "C:\\docs\\report1.txt");
  sendHost({
    type: "results_update",
    query: "report",
    scope_stack: [],
    results: [row0, row1],
    selected_index: 0,
    panel_mode: "search",
    query_gen: 1,
    results_gen: 55,
    force_query_sync: false,
  });

  const rows = app.dom.resultsList.querySelectorAll(".result-row");
  assert.equal(rows.length, 2);

  // Right-click row 1 sends expected_id + results_gen.
  rows[1].dispatchEvent({ type: "contextmenu" });
  assert.deepEqual(postedMessages.at(-1), {
    type: "open_context_menu_at",
    index: 1,
    expected_id: "file:r1",
    results_gen: 55,
  });

  // Pointer drag on row 0 sends expected_id + results_gen.
  rows[0].dispatchEvent({ type: "pointerdown", button: 0, clientX: 10, clientY: 10 });
  document.dispatchEvent({ type: "pointermove", buttons: 1, clientX: 25, clientY: 10 });
  assert.deepEqual(postedMessages.at(-1), {
    type: "start_file_drag",
    index: 0,
    expected_id: "file:r0",
    results_gen: 55,
  });

  // Typing a new query leaves ack pending -> contextmenu and drag on stale rows are blocked.
  typeText("report2");
  const beforeCount = postedMessages.length;
  rows[1].dispatchEvent({ type: "contextmenu" });
  rows[0].dispatchEvent({ type: "pointerdown", button: 0, clientX: 10, clientY: 10 });
  document.dispatchEvent({ type: "pointermove", buttons: 1, clientX: 25, clientY: 10 });
  assert.equal(postedMessages.length, beforeCount);
});

test("onboarding step 0 reflects hotkey Ready/Conflict/Inactive consistently and targets general-hotkey", () => {
  const { app, postedMessages, sendHost } = bootApp();

  // 1. Conflict state must NOT claim "全局快捷键已就绪".
  sendHost({
    type: "state_update",
    query: "",
    scope_stack: [],
    results: [],
    selected_index: 0,
    panel_mode: "search",
    locale: "zh-CN",
    show_onboarding: true,
    hotkey_status: { active: false, shortcut: "Alt+Space", conflict: "PowerToys" },
    query_gen: 0,
    results_gen: 1,
    force_query_sync: true,
  });
  assert.equal(app.dom.onboardingTitle.textContent, "快捷键冲突，需调整");
  assert.ok(app.dom.onboardingSubtitle.textContent.includes("PowerToys"));
  const editBtn = app.dom.onboardingBody.querySelector("button");
  assert.ok(editBtn);
  editBtn.click();
  assert.deepEqual(postedMessages.at(-1), { type: "open_settings", tab: "general-hotkey" });

  // 2. Inactive without conflict -> "全局快捷键未激活".
  sendHost({
    type: "state_update",
    query: "",
    scope_stack: [],
    results: [],
    selected_index: 0,
    panel_mode: "search",
    locale: "zh-CN",
    show_onboarding: true,
    hotkey_status: { active: false, shortcut: "Alt+Space", conflict: null },
    query_gen: 0,
    results_gen: 2,
    force_query_sync: true,
  });
  assert.equal(app.dom.onboardingTitle.textContent, "全局快捷键未激活");

  // 3. Active without conflict -> "全局快捷键已就绪".
  sendHost({
    type: "state_update",
    query: "",
    scope_stack: [],
    results: [],
    selected_index: 0,
    panel_mode: "search",
    locale: "zh-CN",
    show_onboarding: true,
    hotkey_status: { active: true, shortcut: "Alt+Space", conflict: null },
    query_gen: 0,
    results_gen: 3,
    force_query_sync: true,
  });
  assert.equal(app.dom.onboardingTitle.textContent, "全局快捷键已就绪");
});

test("PDF body hits prioritize [Page N · snippet] above disambiguated parent subtitle", () => {
  const { app, typeText, sendHost } = bootApp();

  typeText("预算");
  sendHost({
    type: "results_update",
    query: "预算",
    scope_stack: [],
    results: [
      {
        id: "C:\\Work\\Alpha\\2026\\report.pdf",
        title: "report.pdf",
        subtitle: "…\\Alpha\\2026",
        path: "C:\\Work\\Alpha\\2026\\report.pdf",
        kind: "file",
        availability: "local",
        category_badge: "PDF",
        icon_data_uri: null,
        symbol: "doc",
        snippet: "第一季度预算复盘摘要",
        pdf_page: 7,
        has_preview: true,
        highlight_ranges: [],
      },
    ],
    selected_index: 0,
    panel_mode: "search",
    query_gen: 1,
    results_gen: 10,
    force_query_sync: false,
  });

  const rowEl = app.dom.resultsList.querySelectorAll(".result-row")[0];
  assert.ok(rowEl);
  const contentEl = rowEl.querySelector(".row-content");
  const childClasses = contentEl.children.map((c) => c.className);
  assert.deepEqual(childClasses, ["row-top", "row-snippet", "row-subtitle"]);
  assert.equal(contentEl.children[1].textContent, "第 7 页 · 第一季度预算复盘摘要");
  assert.equal(contentEl.children[2].textContent, "…\\Alpha\\2026");
  assert.equal(contentEl.children[2].title, "C:\\Work\\Alpha\\2026\\report.pdf");
});

test("search_diagnostic distinguishes empty-state errors and preserves partial results with footer hint", () => {
  const { app, postedMessages, typeText, sendHost } = bootApp();

  // 1. Zero results + EngineError diagnostic renders diagnostic title/detail + clickable Settings button.
  typeText("budget");
  sendHost({
    type: "results_update",
    query: "budget",
    scope_stack: [],
    results: [],
    selected_index: 0,
    panel_mode: "search",
    query_gen: 1,
    results_gen: 11,
    force_query_sync: false,
    search_diagnostic: {
      kind: "engine_error",
      title: "本地搜索引擎暂时异常",
      detail: "文件检索返回错误：database disk image is malformed",
      action_tab: "about",
    },
  });
  assert.equal(app.dom.emptyState.hidden, false);
  assert.equal(app.dom.emptyStateTitle.textContent, "本地搜索引擎暂时异常");
  const actionBtn = app.dom.emptyState.querySelector(".empty-state-action");
  assert.ok(actionBtn);
  actionBtn.click();
  assert.deepEqual(postedMessages.at(-1), { type: "open_settings", tab: "about" });

  // 2. Partial results + ScopeRestricted diagnostic keeps results and shows clickable footer hint.
  sendHost({
    type: "results_update",
    query: "budget",
    scope_stack: [],
    results: [makeFileRow("app:calc", "Calculator", null)],
    selected_index: 0,
    panel_mode: "search",
    query_gen: 1,
    results_gen: 12,
    force_query_sync: false,
    search_diagnostic: {
      kind: "scope_restricted",
      title: "部分目录因范围或权限受限未完全收录",
      detail: "有 5 处受限/待核验条目",
      action_tab: "index",
    },
  });
  assert.equal(app.dom.emptyState.hidden, true);
  assert.equal(app.dom.resultsList.querySelectorAll(".result-row").length, 1);
  assert.ok(app.dom.statusText.textContent.includes("部分目录因范围或权限受限未完全收录"));
  assert.equal(typeof app.dom.statusText.onclick, "function");
  app.dom.statusText.onclick();
  assert.deepEqual(postedMessages.at(-1), { type: "open_settings", tab: "index" });
});

test("settings.js focuses #hotkey-record-btn on #general-hotkey and focus_settings_target reuse", () => {
  const settingsSrc = fs.readFileSync(path.join(UI_DIR, "settings.js"), "utf8");
  assert.match(settingsSrc, /cleaned === "general-hotkey"/);
  assert.match(settingsSrc, /cleaned === "general-keybindings"/);
  assert.match(settingsSrc, /case "focus_settings_target":/);
  assert.match(settingsSrc, /dom\.hotkeyRecordBtn\.focus\(\)/);
});

test("app.js routes custom keybindings in O(1), updates footer/settings hints, and respects IME composition", () => {
  const { app, postedMessages, typeText, pressKey, sendHost } = bootApp();
  const customList = app.keybindings.all().map((entry) => {
    if (entry.action_id === "panel.toggle_inline_preview") {
      return {
        ...entry,
        current_canonical: "Ctrl+P",
        current_label: "Ctrl+P",
        current_keycaps: ["Ctrl", "P"],
        match_key: "1:P",
        is_customized: true,
      };
    }
    if (entry.action_id === "panel.open_settings") {
      return {
        ...entry,
        current_canonical: "Ctrl+;",
        current_label: "Ctrl+;",
        current_keycaps: ["Ctrl", ";"],
        match_key: "1:;",
        is_customized: true,
      };
    }
    return entry;
  });

  typeText("plan");
  sendHost(
    baseStateUpdate({
      query: "plan",
      query_gen: 1,
      results_gen: 1,
      results: [makeFileRow("f1", "plan.txt", "C:\\plan.txt")],
      keybindings: customList,
    })
  );

  // Footer & settings button title dynamically reflect custom shortcuts.
  assert.ok(app.dom.footerLegend.textContent.includes("Ctrl+P"));
  assert.ok(!app.dom.footerLegend.textContent.includes("Ctrl+Y"));
  assert.ok(app.dom.openSettingsBtn.title.includes("Ctrl+;"));

  // Old Ctrl+Y no longer triggers inline preview; rebound Ctrl+P does.
  postedMessages.length = 0;
  pressKey("y", { code: "KeyY", ctrlKey: true });
  assert.equal(postedMessages.length, 0);

  pressKey("p", { code: "KeyP", ctrlKey: true });
  assert.deepEqual(postedMessages.at(-1), { type: "toggle_inline_preview" });

  // Rebound Ctrl+; opens settings.
  postedMessages.length = 0;
  pressKey(";", { code: "Semicolon", ctrlKey: true });
  assert.deepEqual(postedMessages.at(-1), { type: "open_settings", tab: null });

  // IME composition strictly suppresses custom shortcuts.
  postedMessages.length = 0;
  pressKey("p", { code: "KeyP", ctrlKey: true, isComposing: true });
  assert.equal(postedMessages.length, 0);
});

test("settings-assist.js searches bilingual/pinyin settings, expands targets, and toggles contextual help popovers", () => {
  const src = fs.readFileSync(path.join(UI_DIR, "settings-assist.js"), "utf8");
  const docListeners = new Map();
  const winListeners = new Map();
  const makeClassList = () => {
    const set = new Set();
    return {
      add: (c) => set.add(c),
      remove: (c) => set.delete(c),
      toggle: (c, force) => {
        if (force === undefined) {
          if (set.has(c)) set.delete(c);
          else set.add(c);
        } else if (force) set.add(c);
        else set.delete(c);
      },
      contains: (c) => set.has(c),
    };
  };
  const makeNode = (tag, id = "") => {
    const listeners = new Map();
    const attrs = new Map();
    const node = {
      tagName: String(tag || "DIV").toUpperCase(),
      id,
      value: "",
      hidden: false,
      open: false,
      textContent: "",
      className: "",
      dataset: {},
      style: {},
      children: [],
      classList: makeClassList(),
      scrolled: false,
      get firstChild() {
        return this.children[0] || null;
      },
      appendChild(child) {
        this.children.push(child);
        return child;
      },
      removeChild(child) {
        const i = this.children.indexOf(child);
        if (i >= 0) this.children.splice(i, 1);
        return child;
      },
      setAttribute(k, v) {
        attrs.set(k, String(v));
      },
      getAttribute(k) {
        return attrs.get(k) ?? null;
      },
      addEventListener(type, fn) {
        if (!listeners.has(type)) listeners.set(type, []);
        listeners.get(type).push(fn);
      },
      dispatch(type, evt = {}) {
        for (const fn of listeners.get(type) || []) fn(evt);
      },
      querySelectorAll(sel) {
        if (sel === ".search-result-item") {
          return this.children.filter((c) => c.className.includes("search-result-item"));
        }
        return [];
      },
      contains(target) {
        return target === this || this.children.includes(target);
      },
      closest(sel) {
        if (sel.includes(".help-btn") && this.className.includes("help-btn")) return this;
        return null;
      },
      scrollIntoView() {
        this.scrolled = true;
      },
      getBoundingClientRect() {
        return { left: 260, top: 120, right: 276, bottom: 136, width: 16, height: 16 };
      },
      focus() {},
      select() {},
    };
    return node;
  };

  const searchInput = makeNode("input", "settings-search-input");
  const searchClear = makeNode("button", "settings-search-clear");
  const searchResults = makeNode("div", "settings-search-results");
  searchResults.hidden = true;
  const sidebarNav = makeNode("nav", "sidebar-nav");
  const helpPopover = makeNode("div", "settings-help-popover");
  helpPopover.hidden = true;
  const kbDetails = makeNode("details", "panel-keybindings-details");
  const kbAnchor = makeNode("div", "settings-sec-keybindings");
  const helpBtn = makeNode("button", "help-shortcuts-btn");
  helpBtn.className = "help-btn";
  helpBtn.dataset.helpId = "help.shortcuts";

  const byId = new Map([
    ["settings-search-input", searchInput],
    ["settings-search-clear", searchClear],
    ["settings-search-results", searchResults],
    ["sidebar-nav", sidebarNav],
    ["settings-help-popover", helpPopover],
    ["panel-keybindings-details", kbDetails],
    ["settings-sec-keybindings", kbAnchor],
  ]);

  const fakeDoc = {
    getElementById: (id) => byId.get(id) || null,
    querySelector: () => null,
    querySelectorAll: (sel) => (sel.includes(".help-btn") ? [helpBtn] : []),
    createElement: (tag) => makeNode(tag),
    addEventListener: (type, fn) => {
      if (!docListeners.has(type)) docListeners.set(type, []);
      docListeners.get(type).push(fn);
    },
  };
  const fakeWin = {
    innerWidth: 960,
    innerHeight: 700,
    addEventListener: (type, fn) => {
      if (!winListeners.has(type)) winListeners.set(type, []);
      winListeners.get(type).push(fn);
    },
    requestAnimationFrame: (cb) => cb(),
  };

  const sandbox = {
    window: fakeWin,
    document: fakeDoc,
    setTimeout,
    clearTimeout,
  };
  vm.runInNewContext(src, sandbox, { filename: "settings-assist.js" });

  const assist = fakeWin.LumenSettingsAssist;
  assert.ok(assist, "LumenSettingsAssist should be exposed on window");

  const navigatedTabs = [];
  assist.init({
    getLocaleIsZh: () => true,
    onNavigate: (tab) => navigatedTabs.push(tab),
    isRecordingShortcut: () => false,
  });

  assist.updateCatalog({
    items: [
      {
        id: "general.panel_keybindings",
        tab: "general",
        anchor_id: "settings-sec-keybindings",
        expand_target: "panel_keybindings",
        title_zh: "自定义面板快捷键",
        title_en: "Customize Panel Shortcuts",
        summary_zh: "自定义预览、动作菜单、复制文件名/路径",
        summary_en: "Customize preview and action shortcuts",
        keywords: ["kjj", "keybindings", "快捷键"],
      },
      {
        id: "index.mft_acceleration",
        tab: "index",
        anchor_id: "settings-sec-index-status",
        expand_target: null,
        title_zh: "NTFS MFT 加速扫描",
        title_en: "NTFS MFT Acceleration",
        summary_zh: "通过只读卷主文件表加速全盘索引",
        summary_en: "Accelerate NTFS disk scans",
        keywords: ["mft", "ntfs"],
      },
    ],
    help: [
      {
        id: "help.shortcuts",
        title_zh: "快捷键分层规则",
        title_en: "Shortcut Safety Tiers",
        body_zh: "可自由录制或互换面板快捷键。",
        body_en: "Customize or swap panel shortcuts freely.",
        tip_zh: "支持单按 Win 键。",
        tip_en: "Supports standalone Win tap.",
      },
    ],
  });

  // 1. Live pinyin search updates sidebar results and hides nav tabs.
  searchInput.value = "kjj";
  searchInput.dispatch("input");
  assert.equal(sidebarNav.hidden, true);
  assert.equal(searchResults.hidden, false);
  const resultBtns = searchResults.querySelectorAll(".search-result-item");
  assert.equal(resultBtns.length, 1);
  assert.equal(resultBtns[0].dataset.entryId, "general.panel_keybindings");

  // 2. Pressing Enter navigates to target tab, expands details, scrolls, and highlights.
  searchInput.dispatch("keydown", { key: "Enter", preventDefault() {}, stopPropagation() {} });
  assert.deepEqual(navigatedTabs, ["general"]);
  assert.equal(kbDetails.open, true);
  assert.equal(kbAnchor.scrolled, true);
  assert.equal(kbAnchor.classList.contains("is-search-highlight"), true);

  // 3. Pressing Escape clears search and restores sidebar nav.
  searchInput.dispatch("keydown", { key: "Escape", preventDefault() {}, stopPropagation() {} });
  assert.equal(searchInput.value, "");
  assert.equal(sidebarNav.hidden, false);
  assert.equal(searchResults.hidden, true);

  // 4. Clicking a `?` button opens the popover; Escape dismisses it cleanly.
  for (const fn of docListeners.get("click") || []) {
    fn({ target: helpBtn, preventDefault() {}, stopPropagation() {} });
  }
  assert.equal(helpPopover.hidden, false);
  assert.equal(helpBtn.getAttribute("aria-expanded"), "true");
  for (const fn of docListeners.get("keydown") || []) {
    fn({ key: "Escape", preventDefault() {}, stopPropagation() {} });
  }
  assert.equal(helpPopover.hidden, true);
  assert.equal(helpBtn.getAttribute("aria-expanded"), "false");
});

test("knowledge search opens a draft without submitting source text to AI", () => {
  const {document, postedMessages, sendHost} = bootApp();
  const el = id => document.getElementById("knowledge-" + id);
  el("toggle").onclick();
  assert.equal(postedMessages.at(-1).request.action, "search");
  sendHost({type:"knowledge_result",entries:[],error:null});
  el("query").value = "Orion";
  el("search").onclick();
  sendHost({type:"knowledge_result",entries:[{id:1, title:"Orion", source:"notes", text:"<img>42", related:true}], error:null});
  assert.equal(el("ask").disabled,false);
  el("ask").onclick();
  assert.equal(postedMessages.at(-1).type,"knowledge_draft");
  assert.match(postedMessages.at(-1).text,/\[1\] Orion notes\n<img>42/);
});

test("activity drawer combines plugin jobs, agent and indexing", () => {
  const {document,sendHost,postedMessages} = bootApp();
  sendHost(baseStateUpdate({index_status:{indexing:true,total_items:31}}));
  sendHost({type:"agent_activity",running:true});
  sendHost({type:"plugin_task",id:7,title:"timer",output:null});
  assert.equal(document.getElementById("plugin-drawer").childNodes.length,3);
  assert.equal(postedMessages.at(-1).rows,3);
  sendHost({type:"agent_activity",running:false});
  assert.equal(document.getElementById("plugin-drawer").childNodes.length,2);
});

test("folder binding uses the selected space and multi-space AI creates a draft", () => {
  const {app, document, postedMessages, typeText, pressKey, sendHost} = bootApp();
  const el = name => document.getElementById("knowledge-" + name);
  sendHost({type:"space_status",catalog:{spaces:[{id:1,name:"默认"},{id:2,name:"项目"}],folders:[],revision:0}});
  el("toggle").onclick();
  sendHost({type:"knowledge_result",entries:[]});
  el("spaces").childNodes[2].onclick();
  sendHost({type:"knowledge_result",entries:[]});
  el("ocr").checked = true;
  el("bind").onclick();
  assert.deepEqual(JSON.parse(JSON.stringify(postedMessages.at(-1).request)),{op:"bind",space:2,ocr:true});
  el("close").onclick();
  typeText("@项目 @默认 ai Orion");
  pressKey("Enter",{target:app.dom.searchInput});
  assert.deepEqual(JSON.parse(JSON.stringify(postedMessages.at(-1).request)),{action:"scoped",spaces:[2,1],request:{action:"search",query:"Orion"}});
  sendHost({type:"knowledge_result",entries:[{id:1,kind:"sync",title:"A",source:"A.txt",text:"Orion42"}]});
  assert.equal(postedMessages.at(-1).type,"knowledge_draft");
  assert.match(postedMessages.at(-1).text,/Orion42/);
});
