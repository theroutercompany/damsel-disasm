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
  const { noteIndex, noteRequest, noteTarget } = await loadApp();

  const instructions = [
    { address: "0x100000460", labels: ["_helper"] },
    { address: "0x100000464", labels: [] },
    { address: "0x1000004b8", labels: ["_main"] },
    { address: "0x1000004bc" },
  ];
  // The function of a row is the nearest named row at or above it.
  const none = new Map();
  assert.deepEqual(noteTarget(instructions, 3, none), { address: "0x1000004b8", name: "_main" });
  assert.deepEqual(noteTarget(instructions, 1, none), { address: "0x100000460", name: "_helper" });
  assert.equal(noteTarget(instructions.slice(1, 2), 0, none), null);
  assert.equal(noteTarget(null, 0, none), null);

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
  // What it does not send.
  for (const [kind, address, value] of [
    ["rename", "0x1000004b8", "   "],
    ["rename", "0x1000004b8", "0x100000460"],
    ["comment", "0x1000004b8", "c".repeat(4097)],
    ["comment", "nowhere", "text"],
  ]) {
    const refused = noteRequest(kind, address, value);
    assert.equal(refused.body, null);
    assert.notEqual(refused.message, "");
  }

  // After the rename the row is named by it; after the undo, by its symbol.
  const renamed = noteIndex([entry("0x1000004b8", "rename", "entry")]);
  assert.deepEqual(noteTarget(instructions, 3, renamed), { address: "0x1000004b8", name: "entry" });
  const undone = noteIndex([]);
  assert.deepEqual(noteTarget(instructions, 3, undone), { address: "0x1000004b8", name: "_main" });
});
