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

// --- WEB-F26: the callers and callees of the function at the cursor.

// A deferred answer: the test decides when, and with what, it arrives.
function deferred() {
  let resolve;
  const promise = new Promise((done) => {
    resolve = done;
  });
  return { promise, resolve };
}

// A fake callgraph route: every request is recorded with its URL and its
// abort signal, and answered when the test says so.
function fakeRoute() {
  const calls = [];
  const fetchPage = (url, signal) => {
    const answer = deferred();
    calls.push({ url, signal, answer });
    return answer.promise;
  };
  return { calls, fetchPage };
}

const page = (edges, { next = null, total = edges.length, unresolved = 0 } = {}) => ({
  page: {
    function: { address: "0x1000", name: "root" },
    dir: "callees",
    edges,
    count: edges.length,
    total,
    next,
    unresolved,
  },
});
const edge = (address, name, calls = 1, sites = ["0x1004"]) => ({ address, name, calls, sites });
const settle = () => new Promise((done) => setTimeout(done, 0));

test("callers_expand", async () => {
  const { createCallGraph, callgraphRequest, callgraphPage } = await loadApp();

  // The URL of a page: the function by address, the direction, the page
  // size and, for a later page, the `next` of the one before.
  assert.equal(
    callgraphRequest("p/q", "0x1000", "callers"),
    "/api/projects/p%2Fq/callgraph?fn=0x1000&dir=callers&limit=100",
  );
  assert.equal(
    callgraphRequest("p", "0x1000", "callees", "0x2000", 50),
    "/api/projects/p/callgraph?fn=0x1000&dir=callees&limit=50&after=0x2000",
  );
  assert.equal(callgraphRequest("p", "main", "callers"), null);
  assert.equal(callgraphRequest("p", "0x1000", "sideways"), null);

  // The answer as the page keeps it; entries it cannot use are left out.
  assert.deepEqual(
    callgraphPage({
      function: { address: "0x1000", name: "root" },
      dir: "callees",
      edges: [
        { address: "0x2000", name: "alpha", calls: 3, sites: ["0x1004", "0x1010", "bad"] },
        { address: "nowhere", name: "lost", calls: 1, sites: [] },
        { address: "0x3000", name: null, calls: "2", sites: null },
      ],
      count: 3,
      total: 9,
      next: "0x3000",
      unresolved: 2,
    }),
    {
      function: { address: "0x1000", name: "root" },
      dir: "callees",
      edges: [
        { address: "0x2000", name: "alpha", calls: 3, sites: ["0x1004", "0x1010"] },
        { address: "0x3000", name: null, calls: 0, sites: [] },
      ],
      next: "0x3000",
      total: 9,
      unresolved: 2,
    },
  );
  assert.equal(callgraphPage({ edges: "no" }), null);
  assert.equal(callgraphPage(null), null);

  // The tree: the root's edges at depth 1; a row expands one level, read
  // once; a function already above a row is a cycle and does not expand.
  const route = fakeRoute();
  const graph = createCallGraph(route.fetchPage);
  graph.show("p", { address: "0x1000", name: "root" });
  assert.equal(route.calls.length, 1);
  assert.match(route.calls[0].url, /fn=0x1000&dir=callers/);
  assert.deepEqual(
    graph.rows().map((row) => row.kind),
    ["loading"],
  );
  route.calls[0].answer.resolve(
    page([edge("0x1000", "root"), edge("0x2000", "alpha", 2), edge("0x3000", "beta")]),
  );
  await settle();
  let rows = graph.rows();
  assert.deepEqual(
    rows.map((row) => [row.kind, row.address, row.depth, row.cycle]),
    [
      ["edge", "0x1000", 1, true],
      ["edge", "0x2000", 1, false],
      ["edge", "0x3000", 1, false],
    ],
  );
  assert.equal(rows[1].calls, 2);

  graph.toggle(rows[1].path);
  assert.equal(route.calls.length, 2);
  assert.match(route.calls[1].url, /fn=0x2000&dir=callers/);
  route.calls[1].answer.resolve(page([edge("0x1000", "root"), edge("0x2000", "alpha"), edge("0x4000", "gamma")], { unresolved: 3 }));
  await settle();
  rows = graph.rows();
  assert.deepEqual(
    rows.map((row) => [row.kind, row.address ?? row.count ?? null, row.depth, row.cycle ?? null]),
    [
      ["edge", "0x1000", 1, true],
      ["edge", "0x2000", 1, false],
      ["edge", "0x1000", 2, true],
      ["edge", "0x2000", 2, true],
      ["edge", "0x4000", 2, false],
      ["unresolved", 3, 2, null],
      ["edge", "0x3000", 1, false],
    ],
  );
  assert.equal(rows[1].expanded, true);
  // A cycle row does not expand and asks nothing.
  graph.toggle(rows[2].path);
  assert.equal(route.calls.length, 2);
  assert.equal(graph.rows().length, rows.length);

  // Collapsing and expanding again reads nothing: the answer is held.
  graph.toggle(rows[1].path);
  assert.equal(graph.rows().length, 3);
  graph.toggle(rows[1].path);
  assert.equal(route.calls.length, 2);
  assert.equal(graph.rows().length, 7);

  // Paging: Load more passes `next` as `after` and appends the page.
  const paged = fakeRoute();
  const big = createCallGraph(paged.fetchPage);
  big.show("p", { address: "0x1000", name: "root" });
  paged.calls[0].answer.resolve(page([edge("0x2000", "a"), edge("0x3000", "b")], { next: "0x3000", total: 3, unresolved: 1 }));
  await settle();
  assert.deepEqual(
    big.rows().map((row) => row.kind),
    ["edge", "edge", "more", "unresolved"],
  );
  big.more("0x1000");
  assert.match(paged.calls[1].url, /after=0x3000/);
  paged.calls[1].answer.resolve(page([edge("0x3000", "b"), edge("0x5000", "c")], { total: 3, unresolved: 1 }));
  await settle();
  assert.deepEqual(
    big.rows().map((row) => row.address ?? row.kind),
    ["0x2000", "0x3000", "0x5000", "unresolved"],
  );
  assert.equal(big.entry("0x1000").total, 3);
});

test("callers_panel_drops_stale_answers", async () => {
  const { createCallGraph } = await loadApp();
  const route = fakeRoute();
  const graph = createCallGraph(route.fetchPage);

  // The direction changes before the answer comes: the answer is dropped,
  // its request aborted, and the other direction is read.
  graph.show("p", { address: "0x1000", name: "root" });
  graph.setDir("callees");
  assert.equal(route.calls[0].signal.aborted, true);
  assert.match(route.calls[1].url, /dir=callees/);
  route.calls[0].answer.resolve(page([edge("0x9000", "stale")]));
  await settle();
  assert.deepEqual(graph.rows().map((row) => row.kind), ["loading"]);
  route.calls[1].answer.resolve(page([edge("0x2000", "fresh")]));
  await settle();
  assert.deepEqual(graph.rows().map((row) => row.address), ["0x2000"]);

  // Back to callers: the dropped answer was not kept, so it is read again.
  graph.setDir("callers");
  assert.equal(route.calls.length, 3);
  assert.match(route.calls[2].url, /fn=0x1000&dir=callers/);
  route.calls[2].answer.resolve(page([edge("0x7000", "caller")]));
  await settle();
  assert.deepEqual(graph.rows().map((row) => row.address), ["0x7000"]);

  // The cursor moves to another function while an expansion is read: the
  // answer is for a tree that is gone.
  graph.toggle(graph.rows()[0].path);
  assert.equal(route.calls.length, 4);
  graph.show("p", { address: "0xa000", name: "other" }, { fetch: false });
  assert.equal(route.calls[3].signal.aborted, true);
  // Not read until the page asks: a cursor that keeps moving asks nothing.
  assert.equal(route.calls.length, 4);
  graph.show("p", { address: "0xb000", name: "third" }, { fetch: false });
  assert.equal(route.calls.length, 4);
  route.calls[3].answer.resolve(page([edge("0x9999", "stale")]));
  await settle();
  graph.fill();
  assert.equal(route.calls.length, 5);
  assert.match(route.calls[4].url, /fn=0xb000/);
  route.calls[4].answer.resolve(page([]));
  await settle();
  assert.deepEqual(graph.rows().map((row) => row.kind), ["none"]);

  // Back to the first function: its answer and its open rows are held, and
  // only the expansion that was dropped is read again.
  graph.show("p", { address: "0x1000", name: "root" });
  assert.equal(route.calls.length, 6);
  assert.match(route.calls[5].url, /fn=0x7000&dir=callers/);
  route.calls[5].answer.resolve(page([edge("0x8000", "deeper")]));
  await settle();
  assert.deepEqual(
    graph.rows().map((row) => [row.address, row.depth]),
    [
      ["0x7000", 1],
      ["0x8000", 2],
    ],
  );

  // Closed: an answer on its way is dropped.
  graph.more("0x1000");
  graph.toggle(graph.rows()[1].path);
  const before = route.calls.length;
  graph.close();
  assert.ok(route.calls.slice(6).every((call) => call.signal.aborted));
  for (const call of route.calls.slice(6)) {
    call.answer.resolve(page([edge("0xdead", "late")]));
  }
  await settle();
  assert.equal(graph.rows().length, 0);
  assert.equal(route.calls.length, before);

  // A failed read is shown and can be read again.
  const failing = fakeRoute();
  const broken = createCallGraph(failing.fetchPage);
  broken.show("p", { address: "0x1000", name: "root" });
  failing.calls[0].answer.resolve({ failure: "no function starts at 0x1000" });
  await settle();
  const [error] = broken.rows();
  assert.equal(error.kind, "error");
  assert.equal(error.failure, "no function starts at 0x1000");
  broken.retry(error.address);
  assert.equal(failing.calls.length, 2);
});

test("callers_panel_keys_and_names", async () => {
  const { callTreeKey, callName, callsText, unresolvedText, noteIndex, shortcutAction, SHORTCUTS } =
    await loadApp();
  const rows = [
    { kind: "edge", id: "e:0x2000", path: ["0x2000"], parent: "", depth: 1, expanded: true, cycle: false },
    { kind: "edge", id: "e:0x2000/0x1000", path: ["0x2000", "0x1000"], parent: "0x2000", depth: 2, expanded: false, cycle: true },
    { kind: "edge", id: "e:0x2000/0x4000", path: ["0x2000", "0x4000"], parent: "0x2000", depth: 2, expanded: false, cycle: false },
    { kind: "unresolved", id: "u:0x2000", parent: "0x2000", depth: 2, count: 1 },
    { kind: "more", id: "m:", parent: "", depth: 1, address: "0x1000" },
  ];
  assert.deepEqual(callTreeKey(rows, -1, "ArrowDown"), { move: 0 });
  // From a row that is no stop (one being read), the arrows go to the
  // nearest stop on that side, not to the top.
  assert.deepEqual(callTreeKey(rows, 3, "ArrowDown"), { move: 4 });
  assert.deepEqual(callTreeKey(rows, 3, "ArrowUp"), { move: 2 });
  assert.equal(callTreeKey(rows, 3, "Enter"), null);
  assert.equal(callTreeKey(rows, 3, "ArrowRight"), null);
  assert.deepEqual(callTreeKey(rows, 2, "ArrowDown"), { move: 4 });
  assert.deepEqual(callTreeKey(rows, 4, "ArrowUp"), { move: 2 });
  assert.deepEqual(callTreeKey(rows, 2, "Home"), { move: 0 });
  assert.deepEqual(callTreeKey(rows, 0, "End"), { move: 4 });
  // Right expands a closed row, or goes into an open one; Left closes an
  // open row, or goes to the row above it in the tree.
  assert.deepEqual(callTreeKey(rows, 2, "ArrowRight"), { act: "expand", index: 2 });
  assert.deepEqual(callTreeKey(rows, 0, "ArrowRight"), { move: 1 });
  assert.equal(callTreeKey(rows, 1, "ArrowRight"), null);
  assert.deepEqual(callTreeKey(rows, 2, "ArrowLeft"), { move: 0 });
  assert.deepEqual(callTreeKey(rows, 0, "ArrowLeft"), { act: "collapse", index: 0 });
  // Enter goes to the function, Shift+Enter to its first call site.
  assert.deepEqual(callTreeKey(rows, 2, "Enter"), { act: "open", index: 2 });
  assert.deepEqual(callTreeKey(rows, 2, "Enter", { shift: true }), { act: "site", index: 2 });
  assert.deepEqual(callTreeKey(rows, 4, "Enter"), { act: "more", index: 4 });
  assert.equal(callTreeKey([], -1, "ArrowDown"), null);

  // Names: the binary's text, shown with its hidden characters escaped; a
  // rename wins; no name is a stub in a stub section, else sub_.
  const sections = [
    { name: ".plt", address: "0x1000", size: "0x100" },
    { name: ".text", address: "0x2000", size: "0x1000" },
  ];
  const none = new Map();
  assert.deepEqual(callName({ address: "0x2100", name: "deflate" }, none, sections), {
    text: "deflate",
    kind: "name",
  });
  assert.deepEqual(callName({ address: "0x2100", name: "a‮b\nc<img src=x>" }, none, sections), {
    text: "a\\u{202e}b\\nc<img src=x>",
    kind: "name",
  });
  assert.deepEqual(callName({ address: "0x1010", name: null }, none, sections), {
    text: "stub 0x1010",
    kind: "stub",
  });
  assert.deepEqual(callName({ address: "0x2200", name: null }, none, sections), {
    text: "sub_2200",
    kind: "sub",
  });
  const notes = noteIndex([{ address: "0x2100", kind: "rename", value: "compress" }]);
  assert.deepEqual(callName({ address: "0x2100", name: "deflate" }, notes, sections), {
    text: "compress",
    kind: "rename",
  });
  const long = callName({ address: "0x2100", name: "x".repeat(1000) }, none, sections).text;
  assert.ok(long.length < 300 && long.endsWith("…"));

  assert.equal(callsText(1), "1 call");
  assert.equal(callsText(3), "3 calls");
  assert.match(unresolvedText(2, "callees"), /^2 calls /);
  assert.match(unresolvedText(1, "callers"), /^1 call /);

  // `k` opens the panel; one action per key, never while typing.
  assert.equal(shortcutAction("k").action, "calls");
  assert.equal(shortcutAction("k", { typing: true }).action, null);
  assert.equal(shortcutAction("k", { modal: true }).action, null);
  assert.equal(SHORTCUTS.filter((shortcut) => shortcut.match[0].key === "k").length, 1);
});

test("callers_panel_tab_keys_leave_modified_arrows", async () => {
  const { callTabKey } = await loadApp();

  // A bare arrow on a direction tab goes to the other tab.
  assert.equal(callTabKey("ArrowLeft"), "switch");
  assert.equal(callTabKey("ArrowRight"), "switch");
  assert.equal(callTabKey("ArrowRight", { shift: true }), "switch");

  // With Alt, Ctrl or Meta the press is not the tab's: Alt+← and Alt+→
  // stay Back and Forward.
  assert.equal(callTabKey("ArrowLeft", { alt: true }), null);
  assert.equal(callTabKey("ArrowRight", { alt: true }), null);
  assert.equal(callTabKey("ArrowLeft", { ctrl: true }), null);
  assert.equal(callTabKey("ArrowRight", { meta: true }), null);

  // Any other key is not the tab's either.
  assert.equal(callTabKey("ArrowDown"), null);
  assert.equal(callTabKey("k"), null);
});

test("callers_panel_active_row_stays_in_place", async () => {
  const { callActiveRow } = await loadApp();
  const e = (id) => ({ kind: "edge", id: `e:${id}` });
  const more = { kind: "more", id: "m:" };
  const note = { kind: "unresolved", id: "u:" };

  // The row the keys act on is still drawn: it stays.
  assert.equal(callActiveRow([e("a"), e("b"), more], [e("a"), e("b"), e("c"), more], "e:b"), "e:b");

  // Load more is replaced by the rows it read: the first of them is the
  // row at its place.
  assert.equal(callActiveRow([e("a"), e("b"), more], [e("a"), e("b"), e("c"), e("d")], "m:"), "e:c");

  // The place holds no row to stop at: the nearest one above it.
  assert.equal(callActiveRow([e("a"), e("b"), more], [e("a"), e("b"), note], "m:"), "e:b");
  assert.equal(callActiveRow([e("a"), e("b"), more], [e("a")], "m:"), "e:a");

  // An error row deep in the tree that reads well: the first row read.
  const error = { kind: "error", id: "x:a" };
  assert.equal(callActiveRow([e("a"), error, e("b")], [e("a"), e("a/c"), e("a/d"), e("b")], "x:a"), "e:a/c");

  // While the row is read again a Reading row holds its place, and the
  // rows that then come take it over; so does the error row of a read
  // that failed again.
  const reading = { kind: "loading", id: "l:a" };
  assert.equal(callActiveRow([e("a"), error, e("b")], [e("a"), reading, e("b")], "x:a"), "l:a");
  assert.equal(callActiveRow([e("a"), reading, e("b")], [e("a"), e("a/c"), e("b")], "l:a"), "e:a/c");
  assert.equal(callActiveRow([e("a"), reading, e("b")], [e("a"), error, e("b")], "l:a"), "x:a");
  // A Reading row that was never the place of the active row takes nothing.
  assert.equal(callActiveRow([e("a"), e("b")], [e("a"), reading, e("b")], "e:z"), "e:a");

  // No row above the place: the first stop. No row was active, or the row
  // was never drawn: the first stop too. No stop at all: null.
  assert.equal(callActiveRow([note, more], [note, note, e("a")], "m:"), "e:a");
  assert.equal(callActiveRow([e("a"), e("b")], [e("c"), e("d")], null), "e:c");
  assert.equal(callActiveRow([], [e("c"), e("d")], "e:z"), "e:c");
  assert.equal(callActiveRow([e("a")], [note], "e:a"), null);
});

test("callers_panel_keeps_what_the_tree_shows", async () => {
  const { createCallGraph } = await loadApp();
  const route = fakeRoute();
  // Room for two answers, and a tree that shows three.
  const graph = createCallGraph(route.fetchPage, { held: 2 });
  graph.show("p", { address: "0x1000", name: "root" });
  route.calls[0].answer.resolve(page([edge("0x2000", "a"), edge("0x3000", "b")]));
  await settle();
  graph.toggle(["0x2000"]);
  route.calls[1].answer.resolve(page([edge("0x4000", "c")]));
  await settle();
  graph.toggle(["0x3000"]);
  route.calls[2].answer.resolve(page([edge("0x5000", "d")]));
  await settle();

  // Nothing the tree shows was dropped: no row is left reading, and
  // nothing is read twice.
  assert.deepEqual(
    graph.rows().map((row) => row.kind),
    ["edge", "edge", "edge", "edge"],
  );
  assert.equal(route.calls.length, 3);

  // What the tree no longer shows gives way: another function's answer
  // pushes the old ones out, and they are read again when shown again.
  graph.show("p", { address: "0x7000", name: "other" });
  route.calls[3].answer.resolve(page([edge("0x8000", "e")]));
  await settle();
  graph.show("p", { address: "0x1000", name: "root" });
  assert.equal(route.calls.length, 5);
});
