// The function list of a project (WEB-F06) under `node --test`: a virtual
// list over the functions route, paged by key, filtered and ordered by the
// server. These are its pure parts; the DOM is built from them in app.js.
import assert from "node:assert/strict";
import test from "node:test";

const loadApp = () => import("../app.js");

const row = (n) => ({ address: `0x${(0x1000 + n * 16).toString(16)}`, name: `f${n}`, seeds: [] });
// The answer of the route for rows `from` up to `to`.
const answerOf = (from, to, { total = 1000, next = `k${to}`, sort = "address" } = {}) => ({
  functions: Array.from({ length: to - from }, (_, n) => row(from + n)),
  count: to - from,
  total,
  sort,
  ...(next === null ? {} : { next }),
});

test("function_list_requests_ask_for_a_page_by_key_or_by_position", async () => {
  const { functionsRequest, FUNCTIONS_PAGE } = await loadApp();

  assert.ok(FUNCTIONS_PAGE > 0 && FUNCTIONS_PAGE <= 1000, "the route refuses more than 1000");
  assert.equal(
    functionsRequest("/projects/a b.damsel"),
    `/api/projects/%2Fprojects%2Fa%20b.damsel/functions?limit=${FUNCTIONS_PAGE}&sort=address`,
  );
  // The filter and the order are the server's; a key is sent as it came.
  assert.equal(
    functionsRequest("p", { sort: "name", filter: "a b&c=d", after: "n.10.1.6162", limit: 50 }),
    "/api/projects/p/functions?limit=50&sort=name&name=a+b%26c%3Dd&after=n.10.1.6162",
  );
  // A position is for a page that no key leads to: a jump.
  assert.equal(
    functionsRequest("p", { offset: 4200, limit: 100 }),
    "/api/projects/p/functions?limit=100&sort=address&offset=4200",
  );
  // The first page has neither; a key wins over a position; nothing the
  // server would refuse is sent.
  assert.equal(
    functionsRequest("p", { offset: 0, limit: 10 }),
    "/api/projects/p/functions?limit=10&sort=address",
  );
  assert.equal(
    functionsRequest("p", { after: "a.1.1", offset: 7, limit: 10 }),
    "/api/projects/p/functions?limit=10&sort=address&after=a.1.1",
  );
  assert.equal(
    functionsRequest("p", { sort: "size", offset: -3, limit: 10 }),
    "/api/projects/p/functions?limit=10&sort=address",
  );
  assert.equal(
    functionsRequest("p", { limit: 5000 }),
    "/api/projects/p/functions?limit=1000&sort=address",
  );
  // A page whose reader has the count already does not ask for it again.
  assert.equal(
    functionsRequest("p", { sort: "name", after: "n.10.1.61", total: false }),
    "/api/projects/p/functions?limit=100&sort=name&after=n.10.1.61&total=0",
  );
  assert.equal(
    functionsRequest("p", { total: true }),
    "/api/projects/p/functions?limit=100&sort=address",
  );
});

test("function_list_page_is_the_answer_as_the_list_keeps_it", async () => {
  const { functionsPage } = await loadApp();

  const page = functionsPage({
    functions: [
      { address: "0x1000", name: "_main", seeds: ["symbol_table"] },
      { address: "0xFFFFFFF007004000", name: null, seeds: [] },
    ],
    count: 2,
    total: 87650,
    sort: "name",
    next: "n.1000.1.5f6d61696e",
  });
  assert.deepEqual(page, {
    rows: [
      { address: "0x1000", name: "_main", seeds: ["symbol_table"] },
      { address: "0xfffffff007004000", name: null, seeds: [] },
    ],
    next: "n.1000.1.5f6d61696e",
    total: 87650,
    sort: "name",
  });
  // The last page has no `next`.
  const last = functionsPage({ functions: [], count: 0, total: 0, sort: "address" });
  assert.deepEqual(last, { rows: [], next: null, total: 0, sort: "address" });
  // A row is where its position says: one that is no function is no page.
  assert.equal(functionsPage({ functions: [{ address: "main" }], total: 1, sort: "address" }), null);
  for (const unusable of [null, undefined, "x", {}, { functions: "x" }, { functions: [null] }]) {
    assert.equal(functionsPage(unusable), null);
  }
  // A count that is no count, or a sort the page does not know, is not kept.
  assert.equal(functionsPage({ functions: [], total: "many", sort: "address" }).total, null);
  assert.equal(functionsPage({ functions: [], total: -1, sort: "address" }).total, null);
  assert.equal(functionsPage({ functions: [], total: 0, sort: "size" }).sort, null);
});

test("function_list_window_holds_a_bounded_number_of_rows", async () => {
  const { functionsWindow } = await loadApp();
  const view = { rowHeight: 28, viewport: 280, overscan: 5 };

  // 1000 rows of 28 px: the rows in view and a few more each side.
  assert.deepEqual(functionsWindow({ ...view, total: 1000, scrollTop: 0 }), {
    first: 0,
    last: 15,
    top: 0,
    height: 28000,
  });
  assert.deepEqual(functionsWindow({ ...view, total: 1000, scrollTop: 2800 }), {
    first: 95,
    last: 115,
    top: 95 * 28,
    height: 28000,
  });
  // The end: the last row ends where the list does.
  const end = functionsWindow({ ...view, total: 1000, scrollTop: 28000 - 280 });
  assert.equal(end.last, 1000);
  assert.equal(end.top + (end.last - end.first) * 28, 28000);
  // A scroll position out of range is the nearest one in range.
  assert.deepEqual(functionsWindow({ ...view, total: 1000, scrollTop: 99999 }), end);
  assert.deepEqual(
    functionsWindow({ ...view, total: 1000, scrollTop: -40 }),
    functionsWindow({ ...view, total: 1000, scrollTop: 0 }),
  );
  // Half a row down still draws the row that is half in view.
  const half = functionsWindow({ ...view, total: 1000, scrollTop: 14 });
  assert.equal(half.first, 0);
  assert.equal(half.last, 16);
  // A list shorter than its box, and no list.
  assert.deepEqual(functionsWindow({ ...view, total: 5, scrollTop: 0 }), {
    first: 0,
    last: 5,
    top: 0,
    height: 140,
  });
  assert.deepEqual(functionsWindow({ ...view, total: 0, scrollTop: 0 }), {
    first: 0,
    last: 0,
    top: 0,
    height: 0,
  });
  // The count is not known yet: no row is drawn.
  assert.deepEqual(functionsWindow({ ...view, total: null, scrollTop: 0 }), {
    first: 0,
    last: 0,
    top: 0,
    height: 0,
  });

  // Half a million functions: a few rows in the document wherever the
  // reader is, and the last row is the last row.
  const most = Math.ceil(280 / 28) + 2 * 5 + 1;
  for (const scrollTop of [0, 1, 123456, 5_000_000, 14_000_000 - 280]) {
    const found = functionsWindow({ ...view, total: 500_000, scrollTop });
    assert.ok(found.last - found.first <= most, `${scrollTop}: ${found.last - found.first}`);
    assert.equal(found.height, 14_000_000);
    assert.equal(found.top, found.first * 28);
  }
  assert.equal(functionsWindow({ ...view, total: 500_000, scrollTop: 14_000_000 }).last, 500_000);
});

test("function_list_window_squeezes_a_list_the_browser_cannot_scroll", async () => {
  const { functionsWindow } = await loadApp();
  // Ten million rows of 28 px are more than a box can be high: the scroll
  // height is capped and a pixel of scroll is more than a row.
  const view = { rowHeight: 28, viewport: 280, overscan: 5, total: 10_000_000, maxHeight: 1_000_000 };
  const most = Math.ceil(280 / 28) + 2 * 5 + 1;
  for (const scrollTop of [0, 1, 4321, 500_000, 999_000, 1_000_000 - 280]) {
    const found = functionsWindow({ ...view, scrollTop });
    assert.equal(found.height, 1_000_000);
    assert.ok(found.last - found.first <= most, `${scrollTop}: ${found.last - found.first}`);
    assert.ok(found.first >= 0 && found.last <= 10_000_000);
  }
  // The ends are the ends: the first row at the top, the last row at the
  // bottom of the box.
  assert.equal(functionsWindow({ ...view, scrollTop: 0 }).first, 0);
  assert.equal(functionsWindow({ ...view, scrollTop: 0 }).top, 0);
  const end = functionsWindow({ ...view, scrollTop: 1_000_000 - 280 });
  assert.equal(end.last, 10_000_000);
  assert.equal(end.top + (end.last - end.first) * 28, 1_000_000);
  // Further down is further on in the list.
  const rows = [0, 250_000, 500_000, 750_000].map((scrollTop) => functionsWindow({ ...view, scrollTop }).first);
  assert.deepEqual([...rows].sort((a, b) => a - b), rows);
  assert.ok(rows[2] > 4_000_000 && rows[2] < 6_000_000, `${rows}`);
});

test("function_list_scroll_for_brings_a_row_into_view", async () => {
  const { functionsScrollFor } = await loadApp();
  const view = { rowHeight: 28, viewport: 280, total: 1000 };

  // A row in view stays where it is.
  assert.equal(functionsScrollFor(5, { ...view, scrollTop: 0 }), null);
  assert.equal(functionsScrollFor(9, { ...view, scrollTop: 0 }), null);
  // Below the view: it ends where the box ends. Above: it starts there.
  assert.equal(functionsScrollFor(10, { ...view, scrollTop: 0 }), 10 * 28 + 28 - 280);
  assert.equal(functionsScrollFor(3, { ...view, scrollTop: 2800 }), 3 * 28);
  // A far row (End, Home) and the ends of the list.
  assert.equal(functionsScrollFor(999, { ...view, scrollTop: 0 }), 28000 - 280);
  assert.equal(functionsScrollFor(0, { ...view, scrollTop: 28000 - 280 }), 0);
  // A row that is not in the list is no place.
  assert.equal(functionsScrollFor(1000, { ...view, scrollTop: 0 }), null);
  assert.equal(functionsScrollFor(-1, { ...view, scrollTop: 0 }), null);
  // In a squeezed list the answer is where that row shows (to a row).
  const squeezed = { rowHeight: 28, viewport: 280, total: 10_000_000, maxHeight: 1_000_000 };
  assert.equal(functionsScrollFor(9_999_999, { ...squeezed, scrollTop: 0 }), 1_000_000 - 280);
  assert.equal(functionsScrollFor(0, { ...squeezed, scrollTop: 600_000 }), 0);
});

test("function_list_plans_the_pages_the_rows_in_view_need", async () => {
  const { createFunctionList, FUNCTIONS_PAGE } = await loadApp();
  assert.ok(FUNCTIONS_PAGE >= 20);
  const list = createFunctionList({ size: 10, kept: 4 });

  // Before the count is known only the first page is asked for, and once.
  list.reset({ sort: "address", filter: "" });
  assert.equal(list.total, null);
  const first = list.plan(0, 25);
  assert.deepEqual(first, [{ generation: list.generation, page: 0, after: null, offset: null }]);
  assert.deepEqual(list.plan(0, 25), []);
  assert.equal(list.state(0), "loading");

  // The first page tells the count and the key of the page after it.
  assert.equal(list.accept(first[0], { rows: answerPage(0, 10), next: "k10", total: 95, sort: "address" }), true);
  assert.equal(list.total, 95);
  assert.equal(list.state(0), "loaded");
  assert.equal(list.row(3).name, "f3");
  assert.equal(list.row(10), null);
  // The page after a page held goes on by its key; a page that follows a
  // page not held yet is asked for by position.
  const next = list.plan(5, 25);
  assert.deepEqual(next, [
    { generation: list.generation, page: 1, after: "k10", offset: null },
    { generation: list.generation, page: 2, after: null, offset: 20 },
  ]);
  // A jump far into the list asks for the page that holds the row.
  const far = list.plan(94, 95);
  assert.deepEqual(far, [{ generation: list.generation, page: 9, after: null, offset: 90 }]);
  // No page is asked for past the end of the list.
  assert.deepEqual(list.plan(90, 500), []);
  assert.equal(list.state(9), "loading");
  assert.equal(list.state(8), null);
  // The last page is short and has no key after it.
  assert.equal(
    list.accept(far[0], { rows: answerPage(90, 95), next: null, total: 95, sort: "address" }),
    true,
  );
  assert.equal(list.row(94).name, "f94");
  assert.equal(list.row(95), null);
  assert.deepEqual(list.plan(80, 95), [
    { generation: list.generation, page: 8, after: null, offset: 80 },
  ]);
});

function answerPage(from, to) {
  return Array.from({ length: to - from }, (_, n) => row(from + n));
}

test("function_list_drops_answers_that_a_newer_filter_or_order_outdates", async () => {
  const { createFunctionList, functionsPage } = await loadApp();
  const list = createFunctionList({ size: 10, kept: 4 });

  list.reset({ sort: "address", filter: "" });
  const old = list.plan(0, 10)[0];
  // The reader types a filter before the answer comes.
  list.reset({ sort: "address", filter: "al" });
  assert.equal(list.filter, "al");
  assert.equal(list.total, null);
  const current = list.plan(0, 10)[0];
  assert.notEqual(current.generation, old.generation);
  // The old answer is dropped, whenever it comes; it leaves nothing.
  const stale = functionsPage(answerOf(0, 10, { total: 1000 }));
  assert.equal(list.accept(old, stale), false);
  assert.equal(list.total, null);
  assert.equal(list.row(0), null);
  assert.equal(list.state(0), "loading");
  // The newer answer is used, and an answer comes once.
  const fresh = functionsPage(answerOf(0, 3, { total: 3, next: null }));
  assert.equal(list.accept(current, fresh), true);
  assert.equal(list.total, 3);
  assert.equal(list.accept(current, fresh), false);
  // A failure of an old request does not mark the new list.
  list.reset({ sort: "name", filter: "al" });
  assert.equal(list.fail(current), false);
  assert.equal(list.failed, false);
  // An answer for another order than the list's is not used.
  const named = list.plan(0, 10)[0];
  assert.equal(list.accept(named, functionsPage(answerOf(0, 10, { sort: "address" }))), false);
  assert.equal(list.accept(named, functionsPage(answerOf(0, 10, { sort: "name" }))), true);
  assert.equal(list.sort, "name");
});

test("function_list_remembers_a_failure_until_the_reader_asks_again", async () => {
  const { createFunctionList } = await loadApp();
  const list = createFunctionList({ size: 10, kept: 4 });
  list.reset({ sort: "address", filter: "" });
  const ticket = list.plan(0, 10)[0];
  assert.equal(list.fail(ticket), true);
  assert.equal(list.failed, true);
  assert.equal(list.state(0), "failed");
  // Scrolling does not ask again by itself.
  assert.deepEqual(list.plan(0, 10), []);
  list.retry();
  assert.equal(list.failed, false);
  assert.equal(list.plan(0, 10).length, 1);
});

test("function_list_holds_a_bounded_number_of_pages", async () => {
  const { createFunctionList, functionsPage } = await loadApp();
  const list = createFunctionList({ size: 10, kept: 3 });
  list.reset({ sort: "address", filter: "" });
  // Reading down a list of 1000 rows page after page.
  let key = null;
  for (let page = 0; page < 8; page += 1) {
    const [ticket] = list.plan(page * 10, page * 10 + 10);
    assert.equal(ticket.page, page);
    assert.equal(ticket.after, page === 0 ? null : key);
    const answer = functionsPage(answerOf(page * 10, page * 10 + 10, { total: 1000 }));
    assert.equal(list.accept(ticket, answer), true);
    key = answer.next;
    assert.ok(list.held <= 3, `${list.held} pages held`);
  }
  // The pages nearest the last one stay.
  assert.equal(list.row(79).name, "f79");
  assert.equal(list.row(50).name, "f50");
  assert.equal(list.row(0), null);
  assert.equal(list.state(0), null);
  // A page that went is asked for again by position.
  assert.deepEqual(list.plan(0, 10), [
    { generation: list.generation, page: 0, after: null, offset: null },
  ]);
});

test("function_list_count_line", async () => {
  const { functionsCountText } = await loadApp();

  // Before the first answer, and for a project with no function.
  assert.equal(functionsCountText({ total: null, loading: true }), "Reading the functions…");
  assert.equal(functionsCountText({ total: null, loading: false }), "");
  assert.equal(functionsCountText({ total: 0, all: 0, filter: "", sort: "address" }), "The project has no functions.");
  // A filter: how many match of how many there are.
  assert.equal(
    functionsCountText({ total: 1234, all: 87650, filter: "alloc", sort: "address" }),
    "1,234 of 87,650",
  );
  assert.equal(
    functionsCountText({ total: 1234, all: 87650, filter: "alloc", sort: "name" }),
    "1,234 of 87,650",
  );
  assert.equal(functionsCountText({ total: 1, all: 87650, filter: "x", sort: "address" }), "1 of 87,650");
  assert.equal(functionsCountText({ total: 0, all: 87650, filter: "zz", sort: "address" }), "No function matches · 0 of 87,650");
  assert.equal(functionsCountText({ total: 12, all: null, filter: "zz", sort: "address" }), "12 match");
  // No filter: all of them; in name order the named ones of all.
  assert.equal(functionsCountText({ total: 87650, all: 87650, filter: "", sort: "address" }), "87,650 functions");
  assert.equal(functionsCountText({ total: 1, all: 1, filter: "", sort: "address" }), "1 function");
  assert.equal(functionsCountText({ total: 65000, all: 87650, filter: "", sort: "name" }), "65,000 named of 87,650");
  assert.equal(functionsCountText({ total: 87650, all: 87650, filter: "", sort: "name" }), "87,650 functions");
  assert.equal(functionsCountText({ total: 999, all: null, filter: "", sort: "address" }), "999 functions");
  // A million is written with its separators too.
  assert.equal(functionsCountText({ total: 1234567, all: 9876543, filter: "q", sort: "address" }), "1,234,567 of 9,876,543");
});

test("function_list_row_shows_the_name_as_text_and_says_unnamed_in_words", async () => {
  const { functionRowParts } = await loadApp();

  assert.deepEqual(functionRowParts({ address: "0x1000", name: "_main" }), {
    address: "0x1000",
    name: "_main",
    unnamed: false,
  });
  // The state is a word, not a colour or a style.
  assert.deepEqual(functionRowParts({ address: "0x1000", name: null }), {
    address: "0x1000",
    name: "(unnamed)",
    unnamed: true,
  });
  // A name that hides or reorders text is shown with escapes.
  assert.equal(functionRowParts({ address: "0x1", name: "a‮b\u0000" }).name, "a\\u{202e}b\\u{0}");
  assert.equal(functionRowParts({ address: "0x1", name: "<img src=x onerror=1>" }).name, "<img src=x onerror=1>");
});

test("function_list_keys_move_over_the_whole_list", async () => {
  const { stringsStep } = await loadApp();
  // The keys of the strings panel, on a list of half a million rows.
  assert.equal(stringsStep(500_000, 10, "ArrowDown"), 11);
  assert.equal(stringsStep(500_000, 10, "PageDown", 20), 30);
  assert.equal(stringsStep(500_000, 10, "Home"), 0);
  assert.equal(stringsStep(500_000, 10, "End"), 499_999);
  assert.equal(stringsStep(500_000, 499_999, "ArrowDown"), 499_999);
});

test("function_list_command_is_in_the_one_table", async () => {
  const { SHORTCUTS, shortcutAction, shortcutKeys, renderShortcutOverlay, paletteRows } =
    await loadApp();

  const command = SHORTCUTS.find((entry) => entry.action === "functions");
  assert.ok(command, "the table has a functions command");
  assert.deepEqual(command.match, [{ key: "l" }]);
  assert.match(command.title, /function/i);
  assert.ok(command.title.length <= 40);
  assert.match(command.description, /Enter/);
  assert.equal(typeof command.run, "function");
  // It needs the project, like the strings; no row of the listing.
  assert.notEqual(command.available({ image: false, rows: false, project: "none" }), null);
  assert.equal(
    command.available({ image: true, rows: false, project: "ready", references: false, target: false }),
    null,
  );
  // No other command answers to the same key.
  for (const other of SHORTCUTS) {
    if (other.action !== "functions") {
      assert.ok(!other.match.some((step) => step.key.toLowerCase() === "l"), other.action);
    }
  }
  assert.deepEqual(shortcutAction("l"), { action: "functions", prefix: null });
  assert.deepEqual(shortcutAction("l", { typing: true }), { action: null, prefix: null });
  assert.deepEqual(shortcutAction("l", { ctrl: true }), { action: null, prefix: null });
  assert.deepEqual(shortcutAction("l", { prefix: "c" }), { action: null, prefix: null });
  // The help list and the palette read the entry.
  assert.deepEqual(shortcutKeys(command), ["l"]);
  assert.ok(renderShortcutOverlay().includes(command.description));
  const rows = paletteRows({
    query: "function list",
    ctx: { image: true, rows: true, project: "ready", references: false, target: false },
  });
  assert.ok(rows.some((row) => row.kind === "command" && row.action === "functions" && row.available));
});

test("function_list_is_built_from_text_nodes_and_labelled", async () => {
  const { readFile } = await import("node:fs/promises");
  const script = await readFile(new URL("../app.js", import.meta.url), "utf8");
  for (const name of ["renderFunctions", "functionRowNode", "toggleFunctions", "loadFunctions"]) {
    const start = script.indexOf(`function ${name}(`);
    assert.ok(start >= 0, `app.js has ${name}`);
    const body = script.slice(start, script.indexOf("\nfunction ", start + 1));
    assert.doesNotMatch(body, /innerHTML|insertAdjacentHTML|outerHTML/, name);
  }
  const page = await readFile(new URL("../index.html", import.meta.url), "utf8");
  assert.match(page, /id="functions-button"/);
  assert.match(page, /id="functions-pane"[^>]*hidden/s);
  assert.match(page, /id="functions-list"[^>]*role="listbox"|role="listbox"[^>]*id="functions-list"/s);
  assert.match(page, /id="functions-list"[^>]*tabindex="0"|tabindex="0"[^>]*id="functions-list"/s);
  assert.match(page, /id="functions-filter"/);
  assert.match(page, /id="functions-sort"/);
  assert.match(page, /id="functions-status"[^>]*aria-live|aria-live[^>]*id="functions-status"/s);
  // The list that never showed (nothing opened it) is gone: one list.
  assert.doesNotMatch(page, /project-functions-section|function-filter/);
  assert.doesNotMatch(script, /loadProjectFunctions|project-functions-section/);
});

test("function_list_is_reset_wherever_the_other_widgets_are", async () => {
  const { readFile } = await import("node:fs/promises");
  const script = await readFile(new URL("../app.js", import.meta.url), "utf8");
  // A file or project switch, the first load of a page, a new launch.
  for (const name of ["forgetImage", "adoptImage", "restorePlace"]) {
    const start = script.indexOf(`function ${name}(`);
    assert.ok(start >= 0, name);
    const body = script.slice(start, script.indexOf("\n}\n", start));
    assert.match(body, /forgetFunctions\(\)/, name);
  }
  const launch = script.slice(
    script.indexOf("installTokenRefresh(window"),
    script.indexOf("function readSessionToken"),
  );
  assert.match(launch, /forgetFunctions\(\)/);
  // The reset is the one of the others: the panel closes, an answer on its
  // way is dropped, the rows are forgotten.
  const start = script.indexOf("function forgetFunctions(");
  const body = script.slice(start, script.indexOf("\n}\n", start));
  assert.match(body, /closeFunctions\(\)/);
  assert.match(body, /\.reset\(/);
});

test("function_list_row_height_is_the_one_of_the_style_sheet", async () => {
  const { readFile } = await import("node:fs/promises");
  const { FUNCTIONS_ROW_HEIGHT } = await loadApp();
  // The layout of the list is computed from the height of a row, so the
  // style sheet must give the rows exactly that.
  const css = await readFile(new URL("../styles.css", import.meta.url), "utf8");
  const declared = /\.functions-pane\s*\{[^}]*--functions-row:\s*(\d+)px/s.exec(css);
  assert.ok(declared, "the style sheet declares --functions-row");
  assert.equal(Number(declared[1]), FUNCTIONS_ROW_HEIGHT);
  assert.match(css, /\.functions-row\s*\{[^}]*height:\s*var\(--functions-row\)/s);
  // A narrow window keeps the rows one line high: no wrapping text.
  assert.match(css, /\.functions-row\s*\{[^}]*white-space:\s*nowrap/s);
});
