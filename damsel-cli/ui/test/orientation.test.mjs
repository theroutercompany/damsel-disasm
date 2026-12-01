// Where the selected row is: its function, the offset into it and its
// section, under `node --test`.
import assert from "node:assert/strict";
import test from "node:test";

const loadApp = () => import("../app.js");

const instructions = [
  { address: "0x100000460", labels: ["_helper"] },
  { address: "0x100000464", labels: [] },
  { address: "0x1000004a0", labels: [] },
  { address: "0x1000004a4" },
  { address: "0x1000004b8", labels: ["_main", "_start"] },
  { address: "0x1000004dc" },
];
const sections = [
  { name: "__TEXT:__text", address: "0x100000460", size: "0xa0" },
  { name: "__TEXT:__cstring", address: "0x100000500", size: "0x10" },
];

test("function_offset_header", async () => {
  const { whereAmI, whereText, functionStep, functionList, noteIndex } = await loadApp();
  const none = new Map();

  // Without a project: the nearest label at or above the row.
  assert.deepEqual(whereAmI(instructions, 5, sections, null, none), {
    name: "_main",
    start: "0x1000004b8",
    offset: "0x24",
    section: "__TEXT:__text",
  });
  assert.deepEqual(whereAmI(instructions, 0, sections, null, none), {
    name: "_helper",
    start: "0x100000460",
    offset: "0x0",
    section: "__TEXT:__text",
  });
  // The unnamed function is not known without a project: the label above.
  assert.equal(whereAmI(instructions, 3, sections, null, none).name, "_helper");
  assert.equal(whereAmI(instructions, 3, sections, null, none).offset, "0x44");
  // No label at or above: only the section.
  assert.deepEqual(whereAmI(instructions.slice(1, 2), 0, sections, null, none), {
    name: null,
    start: null,
    offset: null,
    section: "__TEXT:__text",
  });
  assert.equal(whereAmI(instructions, 9, sections, null, none), null);
  assert.equal(whereAmI(null, 0, sections, null, none), null);

  // With a project: its functions, renames included, also for a function
  // that starts above the listing.
  const functions = functionList({
    functions: [
      { address: "0x100000460", name: "_helper" },
      { address: "0x1000004a0", name: null },
      { address: "0x1000004b8", name: "_main" },
    ],
  });
  const notes = noteIndex([{ address: "0x1000004b8", kind: "rename", value: "entry" }]);
  assert.deepEqual(whereAmI(instructions, 3, sections, functions, notes), {
    name: "sub_1000004a0",
    start: "0x1000004a0",
    offset: "0x4",
    section: "__TEXT:__text",
  });
  assert.equal(whereAmI(instructions, 5, sections, functions, notes).name, "entry");
  assert.deepEqual(whereAmI(instructions.slice(5), 0, sections, functions, none), {
    name: "_main",
    start: "0x1000004b8",
    offset: "0x24",
    section: "__TEXT:__text",
  });
  // An address in no section.
  assert.equal(
    whereAmI([{ address: "0x200000000", labels: ["_far"] }], 0, sections, null, none).section,
    null,
  );

  // The line the header shows.
  assert.equal(
    whereText({ name: "_main", start: "0x1000004b8", offset: "0x24", section: "__TEXT:__text" }),
    "_main+0x24 · __TEXT:__text",
  );
  assert.equal(
    whereText({ name: "_main", start: "0x1000004b8", offset: "0x0", section: null }),
    "_main",
  );
  assert.equal(
    whereText({ name: null, start: null, offset: null, section: "__TEXT:__text" }),
    "__TEXT:__text",
  );
  assert.equal(whereText(null), "");

  // `]` and `[`: the next and the previous row that starts a function,
  // among the rows that show.
  const all = instructions.map((_, index) => index);
  const starts = new Set(["0x100000460", "0x1000004a0", "0x1000004b8"]);
  assert.equal(functionStep(instructions, all, 0, 1, starts), 2);
  assert.equal(functionStep(instructions, all, 2, 1, starts), 4);
  assert.equal(functionStep(instructions, all, 4, 1, starts), null);
  assert.equal(functionStep(instructions, all, 5, -1, starts), 4);
  assert.equal(functionStep(instructions, all, 4, -1, starts), 2);
  assert.equal(functionStep(instructions, all, 0, -1, starts), null);
  // Without a project, the labels are the starts.
  assert.equal(functionStep(instructions, all, 0, 1, new Set()), 4);
  // A row the filter hides is stepped over.
  assert.equal(functionStep(instructions, [0, 1, 4, 5], 0, 1, starts), 4);
});

test("function_keys_wait_for_their_turn", async () => {
  const { shortcutAction } = await loadApp();
  assert.equal(shortcutAction("]").action, "next-function");
  assert.equal(shortcutAction("[").action, "previous-function");
  for (const key of ["[", "]"]) {
    assert.equal(shortcutAction(key, { typing: true }).action, null);
    assert.equal(shortcutAction(key, { modal: true }).action, null);
  }
});

test("function_of_another_section_is_not_named", async () => {
  const { whereAmI, functionList } = await loadApp();
  const functions = functionList({ functions: [{ address: "0x1000004b8", name: "_main" }] });
  const rows = [{ address: "0x100000504", labels: [] }];
  // The row is in the strings, past the end of the code: no function.
  assert.deepEqual(whereAmI(rows, 0, sections, functions, new Map()), {
    name: null,
    start: null,
    offset: null,
    section: "__TEXT:__cstring",
  });
  // The same without a project, for a label of the code above the row.
  const listing = [{ address: "0x1000004b8", labels: ["_main"] }, ...rows];
  assert.equal(whereAmI(listing, 1, sections, null, new Map()).name, null);
  // Without sections there is nothing to bound it with.
  assert.equal(whereAmI(rows, 0, [], functions, new Map()).name, "_main");
});

// An ELF image: section names have no segment part, and code can be in
// several sections (`.plt`, `.text`).
test("function_offset_header_elf", async () => {
  const { whereAmI, whereText, displayAddress, parseGoto } = await loadApp();
  const elfSections = [
    { name: ".plt", shortName: ".plt", segmentName: "", address: "0x401020", size: "0x30" },
    { name: ".text", shortName: ".text", segmentName: "", address: "0x401050", size: "0x1a0" },
  ];
  const rows = [
    { address: "0x401136", size: 1, labels: ["main"] },
    { address: "0x401137", size: 3, labels: [] },
    { address: "0x40113a", size: 5, labels: [] },
  ];
  const where = whereAmI(rows, 2, elfSections, null, new Map());
  assert.deepEqual(where, { name: "main", start: "0x401136", offset: "0x4", section: ".text" });
  assert.equal(whereText(where), "main+0x4 · .text");
  // With a project: the function list decides.
  const functions = [{ address: "0x401136", name: "main" }];
  assert.equal(whereAmI(rows, 1, elfSections, functions, new Map()).offset, "0x1");
  // A row in `.plt` is not in the function above it in `.text`.
  assert.deepEqual(whereAmI([{ address: "0x401030", labels: [] }], 0, elfSections, functions, new Map()), {
    name: null,
    start: null,
    offset: null,
    section: ".plt",
  });
  // The other places a section name shows or is typed.
  assert.equal(displayAddress("0x40113a", "relative", elfSections), ".text+0xea");
  assert.deepEqual(parseGoto(".text:0x10", elfSections), { kind: "address", address: "0x401060" });
});
