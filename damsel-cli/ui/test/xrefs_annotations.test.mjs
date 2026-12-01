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
