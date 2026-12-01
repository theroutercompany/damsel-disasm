// Renames, comments and tags of a project in the page, under `node --test`.
import assert from "node:assert/strict";
import test from "node:test";

const loadApp = () => import("../app.js");

const entry = (address, kind, value) => ({
  object: `function:${address}`,
  address,
  kind,
  value,
  actor: "ui",
});

test("label_replaces_symbol", async () => {
  const { noteIndex, labelLines } = await loadApp();

  const notes = noteIndex([
    entry("0x1000004b8", "rename", "entry"),
    entry("0x1000004B8", "comment", "parses the arguments"),
    entry("0x1000004b8", "comment", "two\nlines"),
    entry("0x1000004b8", "tag", "reviewed"),
    entry("0x100000460", "tag", "leaf"),
  ]);
  assert.deepEqual([...notes.keys()], ["0x1000004b8", "0x100000460"]);

  // A rename takes the place of the symbols, which stay known.
  assert.deepEqual(labelLines(["_main", "ltmp1"], notes.get("0x1000004b8")), {
    names: ["entry"],
    replaced: ["_main", "ltmp1"],
    comments: ["parses the arguments", "two\nlines"],
    tags: ["reviewed"],
  });
  // No rename: the symbols are the names.
  assert.deepEqual(labelLines(["_helper"], notes.get("0x100000460")), {
    names: ["_helper"],
    replaced: [],
    comments: [],
    tags: ["leaf"],
  });
  // No project, or no note at this address.
  assert.deepEqual(labelLines(["_main"], undefined), {
    names: ["_main"],
    replaced: [],
    comments: [],
    tags: [],
  });
  // A stripped function that was renamed still gets its row.
  assert.deepEqual(labelLines([], { rename: "parse", comments: [], tags: [] }).names, ["parse"]);
  // An ordinary row has none.
  assert.equal(labelLines([], undefined), null);
  assert.equal(labelLines(undefined, undefined), null);
  assert.equal(labelLines(["", 7], undefined), null);

  // Answers the page cannot use leave an empty index.
  for (const answer of [null, undefined, "x", {}, [null, 7, { kind: "rename" }]]) {
    assert.equal(noteIndex(answer).size, 0);
  }
  // An annotation of something that is no address is left out.
  assert.equal(noteIndex([{ address: null, kind: "tag", value: "x" }]).size, 0);
});

test("rename_then_undo", async () => {
  const { noteIndex, noteRequest, noteTarget, functionList, labelLines } = await loadApp();

  const instructions = [
    { address: "0x100000460", labels: ["_helper"] },
    { address: "0x100000464", labels: [] },
    { address: "0x1000004a0", labels: [] },
    { address: "0x1000004a4" },
    { address: "0x1000004b8", labels: ["_main"] },
    { address: "0x1000004bc" },
  ];
  // The middle function has no symbol; the project still knows it.
  const functions = functionList({
    functions: [
      { address: "0x1000004B8", name: "_main" },
      { address: "0x100000460", name: "_helper" },
      { address: "0x1000004a0", name: null },
      { address: "nowhere", name: "x" },
      null,
    ],
  });
  assert.deepEqual(
    functions.map((entry) => entry.address),
    ["0x100000460", "0x1000004a0", "0x1000004b8"],
  );
  assert.deepEqual(functionList(null), []);

  // The function of a row is the last one that starts at or before it,
  // named or not.
  const none = new Map();
  const target = (index, notes = none, list = functions, rows = instructions) =>
    noteTarget(rows, index, notes, list);
  assert.deepEqual(target(5), { address: "0x1000004b8", name: "_main" });
  assert.deepEqual(target(1), { address: "0x100000460", name: "_helper" });
  assert.deepEqual(target(3), { address: "0x1000004a0", name: "sub_1000004a0" });
  assert.deepEqual(target(2), { address: "0x1000004a0", name: "sub_1000004a0" });
  // A listing that starts inside a function: the function is above it.
  assert.deepEqual(target(0, none, functions, instructions.slice(5)), {
    address: "0x1000004b8",
    name: "_main",
  });
  // No function at or before the row, or nothing to look in.
  assert.equal(target(0, none, functions.slice(1)), null);
  assert.equal(target(9), null);
  assert.equal(target(0.5), null);
  assert.equal(noteTarget(null, 0, none, functions), null);
  assert.equal(noteTarget(instructions, 0, none, null), null);

  // An unnamed function start gets a row of its own, also when it only
  // has a comment.
  assert.deepEqual(labelLines([], undefined, true, "0x1000004A0").names, ["sub_1000004a0"]);
  assert.deepEqual(
    labelLines([], { rename: null, comments: ["why"], tags: [] }, false, "0x1000004a0").names,
    ["sub_1000004a0"],
  );
  assert.equal(labelLines([], undefined, false, "0x1000004a4"), null);

  // What the page sends for a rename and for a comment.
  assert.deepEqual(noteRequest("rename", "0x1000004B8", "  entry  point ").body, {
    function: "0x1000004b8",
    kind: "rename",
    value: "entry point",
  });
  assert.deepEqual(noteRequest("comment", "0x1000004b8", " first\nsecond ").body, {
    function: "0x1000004b8",
    kind: "comment",
    value: "first\nsecond",
  });
  // The limit counts bytes.
  assert.notEqual(noteRequest("comment", "0x1000004b8", "é".repeat(2048)).body, null);
  // What it does not send.
  for (const [kind, address, value] of [
    ["rename", "0x1000004b8", "   "],
    ["rename", "0x1000004b8", "0x100000460"],
    ["comment", "0x1000004b8", "c".repeat(4097)],
    ["comment", "0x1000004b8", "é".repeat(2049)],
    ["comment", "nowhere", "text"],
  ]) {
    const refused = noteRequest(kind, address, value);
    assert.equal(refused.body, null);
    assert.notEqual(refused.message, "");
  }

  // The newest rename wins. After it the function is named by it; after
  // the undo (the server's list without it), by its symbol again.
  const renamed = noteIndex([
    entry("0x1000004b8", "rename", "start"),
    entry("0x1000004b8", "rename", "entry"),
  ]);
  assert.deepEqual(target(5, renamed), { address: "0x1000004b8", name: "entry" });
  assert.deepEqual(target(5, noteIndex([])), { address: "0x1000004b8", name: "_main" });
});

test("note_keys_wait_for_their_turn", async () => {
  const { shortcutAction } = await loadApp();
  for (const [key, action] of [
    ["n", "rename"],
    [";", "comment"],
    ["u", "undo-note"],
  ]) {
    assert.equal(shortcutAction(key).action, action);
    assert.equal(shortcutAction(key, { typing: true }).action, null);
    assert.equal(shortcutAction(key, { modal: true }).action, null);
    assert.equal(shortcutAction(key, { ctrl: true }).action, null);
    assert.equal(shortcutAction(key, { meta: true }).action, null);
  }
});

test("bookmark_toggle", async () => {
  const { toggleBookmark, loadBookmarks, saveBookmarks, bookmarkText, shortcutAction } =
    await loadApp();
  const store = new Map();
  const storage = {
    getItem: (key) => (store.has(key) ? store.get(key) : null),
    setItem: (key, value) => store.set(key, String(value)),
    removeItem: (key) => store.delete(key),
  };

  // Adding keeps address order; the same address again removes it.
  let list = toggleBookmark([], "0x1000004B8", "_main");
  list = toggleBookmark(list, "0x100000460", "sub sp, sp, #0x20");
  list = toggleBookmark(list, "0xfffffff007004000", "kernel");
  assert.deepEqual(list, [
    { address: "0x100000460", label: "sub sp, sp, #0x20" },
    { address: "0x1000004b8", label: "_main" },
    { address: "0xfffffff007004000", label: "kernel" },
  ]);
  assert.deepEqual(
    toggleBookmark(list, "0x1000004b8", "other").map((mark) => mark.address),
    ["0x100000460", "0xfffffff007004000"],
  );
  // Nothing to mark.
  assert.equal(toggleBookmark(list, "n/a", "x"), list);

  // Kept per file.
  saveBookmarks(storage, "tool", list);
  assert.deepEqual(loadBookmarks(storage, "tool"), list);
  assert.deepEqual(loadBookmarks(storage, "other"), []);
  // Stored data the page cannot use is dropped, entry by entry.
  store.set(
    "damsel-bookmarks:tool",
    JSON.stringify([
      { address: "0x100000460", label: "ok" },
      { address: "0X1", label: "not normal" },
      { address: "0x100000460", label: "again" },
      { address: "0x2", label: 7 },
      null,
    ]),
  );
  assert.deepEqual(loadBookmarks(storage, "tool"), [{ address: "0x100000460", label: "ok" }]);
  store.set("damsel-bookmarks:tool", "{not json");
  assert.deepEqual(loadBookmarks(storage, "tool"), []);

  // The text of a bookmark: the row's name if it starts one, else its
  // instruction, cut to one short line.
  assert.equal(bookmarkText({ labels: ["_main"], rendered: "sub sp, sp, #0x20" }, null), "_main");
  assert.equal(
    bookmarkText({ labels: ["_main"], rendered: "x" }, { rename: "entry", comments: [], tags: [] }),
    "entry",
  );
  assert.equal(bookmarkText({ labels: [], rendered: "bl 0x1000004a0" }, null), "bl 0x1000004a0");
  assert.equal(bookmarkText({ rendered: "a".repeat(200) }, null).length, 80);
  assert.equal(bookmarkText(undefined, null), "");

  // Space toggles; not while typing, in a box, or with a modifier.
  assert.equal(shortcutAction(" ").action, "bookmark");
  assert.equal(shortcutAction(" ", { typing: true }).action, null);
  assert.equal(shortcutAction(" ", { modal: true }).action, null);
  assert.equal(shortcutAction(" ", { ctrl: true }).action, null);
  // A held Space toggles once; its repeats are the page's own and do not
  // scroll, except where Space types or belongs to a box.
  assert.equal(shortcutAction(" ", { repeat: true }).action, null);
  const { spaceHeld } = await loadApp();
  assert.equal(spaceHeld(" ", { repeat: true }), true);
  assert.equal(spaceHeld(" ", { repeat: false }), false);
  assert.equal(spaceHeld("a", { repeat: true }), false);
  assert.equal(spaceHeld(" ", { repeat: true, typing: true }), false);
  assert.equal(spaceHeld(" ", { repeat: true, modal: true }), false);
  assert.equal(spaceHeld(" ", { repeat: true, modified: true }), false);

  // The 80-character cut and the limit of stored bookmarks.
  assert.equal(toggleBookmark([], "0x10", "x".repeat(200))[0].label.length, 80);
  const many = Array.from({ length: 600 }, (_, i) => ({
    address: `0x${(0x1000 + i * 4).toString(16)}`,
    label: "row",
  }));
  store.set("damsel-bookmarks:tool", JSON.stringify(many));
  assert.equal(loadBookmarks(storage, "tool").length, 500);
  // A storage that throws leaves the page with no bookmarks, not an error.
  const broken = {
    getItem: () => {
      throw new Error("blocked");
    },
    setItem: () => {
      throw new Error("blocked");
    },
  };
  assert.deepEqual(loadBookmarks(broken, "tool"), []);
  saveBookmarks(broken, "tool", list);
});

test("xref_drawer_steps", async () => {
  const { xrefList, xrefPlace, xrefStep, noteIndex, shortcutAction, shortcutKeys, SHORTCUTS } =
    await loadApp();

  // The answer of the route: in address order, one entry for each place,
  // with what the page cannot use left out.
  const list = xrefList({
    xrefs: [
      { from: "0x1000004D8", kind: "call", to: "function:0x100000460" },
      { from: "0x1000004c4", kind: "call", to: "function:0x100000460" },
      { from: "0x1000004d8", kind: "call", to: "function:0x100000460" },
      { from: "0x1000004d8", kind: "data", to: "function:0x100000460" },
      { from: "0x100000a00", kind: 7, to: "function:0x100000460" },
      { from: "nowhere", kind: "call" },
      { kind: "call" },
      null,
    ],
    count: 8,
  });
  assert.deepEqual(list, [
    { from: "0x1000004c4", kind: "call" },
    { from: "0x1000004d8", kind: "call, data" },
    { from: "0x100000a00", kind: "" },
  ]);
  // Hex order, not text order.
  assert.deepEqual(
    xrefList({ xrefs: [{ from: "0x10000", kind: "jump" }, { from: "0x9000", kind: "jump" }] }).map(
      (entry) => entry.from,
    ),
    ["0x9000", "0x10000"],
  );
  for (const answer of [null, undefined, {}, { xrefs: "none" }, { xrefs: [] }]) {
    assert.deepEqual(xrefList(answer), []);
  }

  // The function an entry is in: the last one that starts at or before it.
  const functions = [
    { address: "0x100000460", name: "_exported_sum" },
    { address: "0x1000004a0", name: null },
    { address: "0x1000004b8", name: "_main" },
  ];
  const none = noteIndex([]);
  assert.deepEqual(xrefPlace("0x1000004c4", functions, none), {
    start: "0x1000004b8",
    name: "_main",
    offset: "0xc",
    text: "_main+0xc",
  });
  assert.deepEqual(xrefPlace("0x1000004B8", functions, none), {
    start: "0x1000004b8",
    name: "_main",
    offset: "0x0",
    text: "_main",
  });
  // A function without a name is named by its address.
  assert.equal(xrefPlace("0x1000004a4", functions, none).text, "sub_1000004a0+0x4");
  // A rename of the project shows, in the case it was typed in.
  const notes = noteIndex([
    { object: "function:0x1000004b8", address: "0x1000004b8", kind: "rename", value: "EntryPoint" },
  ]);
  assert.equal(xrefPlace("0x1000004c4", functions, notes).text, "EntryPoint+0xc");
  assert.equal(xrefPlace("0x1000004c4", functions, undefined).text, "_main+0xc");
  // Not known: above every function, no list, no address.
  assert.equal(xrefPlace("0x100000400", functions, none), null);
  assert.equal(xrefPlace("0x1000004c4", [], none), null);
  assert.equal(xrefPlace("0x1000004c4", null, none), null);
  assert.equal(xrefPlace("nowhere", functions, none), null);

  // The steps go round; before the first choice, next is the first entry
  // and previous the last.
  assert.equal(xrefStep(3, -1, 1), 0);
  assert.equal(xrefStep(3, -1, -1), 2);
  assert.equal(xrefStep(3, 0, 1), 1);
  assert.equal(xrefStep(3, 2, 1), 0);
  assert.equal(xrefStep(3, 0, -1), 2);
  assert.equal(xrefStep(3, 2, -1), 1);
  assert.equal(xrefStep(1, 0, 1), 0);
  assert.equal(xrefStep(1, 0, -1), 0);
  // A place the list no longer has counts as no choice.
  assert.equal(xrefStep(2, 5, 1), 0);
  assert.equal(xrefStep(2, 5, -1), 1);
  assert.equal(xrefStep(0, -1, 1), null);
  assert.equal(xrefStep(0, 0, -1), null);

  // The keys act only as plain presses outside a text field.
  for (const [key, action] of [
    ["x", "references"],
    ["X", "references"],
    [".", "next-reference"],
    [",", "previous-reference"],
  ]) {
    assert.equal(shortcutAction(key).action, action);
    assert.equal(shortcutAction(key, { typing: true }).action, null);
    assert.equal(shortcutAction(key, { modal: true }).action, null);
    assert.equal(shortcutAction(key, { ctrl: true }).action, null);
    assert.equal(shortcutAction(key, { meta: true }).action, null);
    assert.equal(shortcutAction(key, { alt: true }).action, null);
    assert.equal(shortcutAction(key, { repeat: true }).action, null);
    // After the first key of a copy pair they are not the second key.
    assert.equal(shortcutAction(key, { prefix: "c" }).action, null);
  }
  // Each key has one action, and the list that `?` shows names it.
  for (const [key, action] of [
    ["x", "references"],
    [".", "next-reference"],
    [",", "previous-reference"],
  ]) {
    const using = SHORTCUTS.filter((shortcut) => shortcut.match[0].key === key);
    assert.equal(using.length, 1);
    assert.equal(using[0].action, action);
    assert.deepEqual(shortcutKeys(using[0]), [key]);
    assert.notEqual(using[0].description, "");
  }
});

test("escape_closes_one_layer", async () => {
  const { escapeClosesReferences, xrefPlace, functionList } = await loadApp();
  // Nothing else open or running: the press closes the references.
  assert.equal(escapeClosesReferences({ help: false, note: false, request: false }), true);
  assert.equal(escapeClosesReferences({}), true);
  // Anything else takes the press and the list stays.
  for (const other of ["help", "goto", "note", "copy", "settings", "request", "typing"]) {
    assert.equal(escapeClosesReferences({ help: false, [other]: true }), false, other);
  }

  // The function of an entry among many functions, the ends included.
  const functions = functionList({
    functions: Array.from({ length: 1000 }, (_, index) => ({
      address: `0x${(0x1000 + index * 0x10).toString(16)}`,
      name: `f${index}`,
    })),
  });
  assert.equal(xrefPlace("0xfff", functions, null), null);
  assert.equal(xrefPlace("0x1000", functions, null).text, "f0");
  assert.equal(xrefPlace("0x100c", functions, null).text, "f0+0xc");
  assert.equal(xrefPlace("0x2a34", functions, null).text, "f419+0x4");
  assert.equal(xrefPlace("0xffffffffffffffff", functions, null).name, "f999");
});

test("hidden_wider_control_is_not_drawn", async () => {
  const { readFile } = await import("node:fs/promises");
  const styles = await readFile(new URL("../styles.css", import.meta.url), "utf8");
  // `.recent-item` sets a display, which would show a hidden button.
  assert.match(styles, /\.xref-wider\[hidden\]\s*\{\s*display:\s*none;/);
});
